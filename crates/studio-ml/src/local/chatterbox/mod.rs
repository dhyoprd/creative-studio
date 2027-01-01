//! Chatterbox Turbo by Resemble AI: speech in the voice of somebody heard in a
//! recording, on ONNX Runtime.
//!
//! The publisher's own ONNX files hold its networks, each in a file of its
//! own. What goes on between them is here, as in the publisher's code:
//! <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/tts_turbo.py>.
//!
//! 1. The encoder listens to the recording once for a whole Job.
//! 2. The language Model goes on from that and from a text with the tokens of
//!    the speech, one at a time.
//! 3. The decoder makes the sound of them, out of noise.
//!
//! It gives what the publisher's code gives, but for two things that the files
//! leave out (#274). The language Model hears six seconds of the recording and
//! not fifteen, and what it is told of the whole voice is always the same. And
//! nobody marks the sound: the publisher's code adds a watermark after the last
//! network.

mod draw;
mod text;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use half::f16;
use ort::memory::Allocator;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Outlet, Shape, Tensor, TensorElementType};
use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::SeedableRng;
use rand_distr::{Distribution, StandardNormal};
use studio_core::JobFailure;
use tokenizers::Tokenizer;

use super::graph::Chance;
use super::onnx;
use super::residents::PartKey;
use super::{NoResult, Task};
use crate::onnx_runtime::DeviceTier;
use crate::weights::Lease;
pub(super) use text::pieces;

/// The samples of a second of what it hears and says.
pub(super) const RATE: u32 = 24_000;
/// The samples that one token of speech stands for.
const EACH: usize = 960;
/// The most tokens it says in one go: forty seconds.
const MOST: usize = 1000;

/// The token that speech starts from, the one that it ends with, and the one of
/// silence. Those below the first are speech.
const START: i64 = 6561;
const STOP: i64 = 6562;
const SILENCE: i64 = 4299;
/// How many of silence its sound ends with.
const SILENCES: usize = 3;
/// The token that a text ends with.
const TEXT_ENDS: i64 = 50_256;

/// The files of a build, by what their names begin with.
const TOKENIZER: &str = "tokenizer";
const ENCODER: &str = "speech_encoder";
const EMBEDDING: &str = "embed_tokens";
const LANGUAGE: &str = "language_model";
const DECODER: &str = "conditional_decoder";

/// What it heard of a voice.
pub(super) struct Heard {
    /// What the language Model goes on from.
    prompt: Floats,
    /// What the decoder does: the tokens of the recording, whose voice it is
    /// and how it sounds.
    tokens: Vec<i64>,
    speaker: Floats,
    sound: Floats,
}

/// A tensor of floats, whatever a file keeps them as.
struct Floats {
    shape: Vec<usize>,
    numbers: Vec<f32>,
}

/// Listens to `sound`, somebody speaking, at [`RATE`]. That takes a CPU about a
/// second, and a Job needs it once, so the encoder is never on another device
/// and doesn't stay.
pub(super) fn listen(task: &Task, weights: &Lease, sound: &[f32]) -> Result<Heard, NoResult> {
    task.go_on()?;
    let encoder = file(task, ENCODER);
    let (mut encoder, _) = onnx::open_graph(weights, &encoder, DeviceTier::Cpu, false)?;
    let kind = kind_of(encoder.inputs(), "audio_values")?;
    let sound = floats(&[1, sound.len()], sound, kind)?;
    let mut heard = encoder.run(vec![("audio_values", sound)])?;
    let mut take = |name: &str| heard.remove(name).ok_or_else(|| lacks(name));
    Ok(Heard {
        prompt: numbers(&take("audio_features")?)?,
        tokens: take("audio_tokens")?
            .try_extract_tensor::<i64>()?
            .1
            .to_vec(),
        speaker: numbers(&take("speaker_embeddings")?)?,
        sound: numbers(&take("speaker_features")?)?,
    })
}

/// The Model, loaded as far as it takes to speak.
pub(super) struct Speaker {
    tokenizer: Tokenizer,
    embedding: Session,
    language: Session,
    decoder: Session,
    /// What the decoder is given of chance.
    chances: Vec<Chance>,
}

impl Speaker {
    /// Loads it for `task`, unless it is still there. `working` bytes of the
    /// device's memory are then free for it to speak with.
    pub fn open(
        task: &Task,
        working: u64,
        weights: &Lease,
    ) -> Result<Arc<Mutex<Speaker>>, NoResult> {
        task.go_on()?;
        let parts = [EMBEDDING, LANGUAGE, DECODER];
        let files = task.build.manifest.files.iter();
        let files: Vec<_> = files
            .filter(|file| parts.iter().any(|part| file.name.starts_with(part)))
            .collect();
        let key = PartKey {
            part: "what speaks",
            files: files.iter().map(|file| file.sha256).collect(),
        };
        let bytes = files.iter().map(|file| file.size).sum();
        let load = || {
            let here = task.compute.onnx_tier();
            let open = |name, tier, no_chance| {
                onnx::open_graph(weights, &file(task, name), tier, no_chance)
            };
            let (decoder, chances) = open(DECODER, here, true)?;
            let tokenizer = Tokenizer::from_file(weights.path(&file(task, TOKENIZER)));
            Ok(Mutex::new(Speaker {
                tokenizer: tokenizer.map_err(unreadable)?,
                // It only looks up rows of a table.
                embedding: open(EMBEDDING, DeviceTier::Cpu, false)?.0,
                language: open(LANGUAGE, here, false)?.0,
                decoder,
                chances,
            }))
        };
        let residents = &task.compute.residents;
        residents.get(&key, bytes, working, || Ok(()), load)
    }

    /// The sound of `piece` in the voice that was `heard`, at [`RATE`]. It is
    /// the same for the same `chance`. `step` is told how many tokens there are
    /// so far, and may end it.
    pub fn say(
        &mut self,
        heard: &Heard,
        piece: &str,
        chance: &mut ChaCha20Rng,
        step: impl FnMut(usize) -> Result<(), NoResult>,
    ) -> Result<Vec<f32>, NoResult> {
        let text = self.tokenizer.encode(piece, false).map_err(unreadable)?;
        let text = text.get_ids().iter().map(|&id| i64::from(id)).collect();
        let tokens = self.tokens(heard, text, chance, step)?;
        self.sound(heard, tokens, chance)
    }

    /// The tokens of somebody saying the tokens of a `text`.
    fn tokens(
        &mut self,
        heard: &Heard,
        text: Vec<i64>,
        chance: &mut ChaCha20Rng,
        mut step: impl FnMut(usize) -> Result<(), NoResult>,
    ) -> Result<Vec<i64>, NoResult> {
        let width = *heard.prompt.shape.last().ok_or_else(|| lacks("a width"))?;
        let mut embedded = heard.prompt.numbers.clone();
        embedded.extend(self.embedded_text(text, width)?);

        let inputs: HashMap<String, TensorElementType> = (self.language.inputs().iter())
            .map(|input| (input.name().to_owned(), element(input)))
            .collect();
        let kind = |name: &str| inputs.get(name).copied().ok_or_else(|| lacks(name));
        // What each layer knows of all before, by the name of the input that it
        // goes into.
        let mut known: Vec<(String, DynValue)> = Vec::new();
        for input in self.language.inputs() {
            if input.name().starts_with(KNOWN) {
                known.push((input.name().to_owned(), nothing_known(input)?));
            }
        }
        let (mut tokens, mut before) = (Vec::new(), 0);
        while tokens.len() < MOST {
            step(tokens.len())?;
            let new = embedded.len() / width;
            let all = before + new;
            let places = (before as i64..all as i64).collect();
            let embeds = floats(&[1, new, width], &embedded, kind("inputs_embeds")?)?;
            let mut given: Vec<(String, SessionInputValue)> = vec![
                ("inputs_embeds".to_owned(), embeds.into()),
                ("attention_mask".to_owned(), whole(vec![1; all])?.into()),
                ("position_ids".to_owned(), whole(places)?.into()),
            ];
            let names: Vec<String> = known.iter().map(|(name, _)| name.clone()).collect();
            given.extend(known.drain(..).map(|(name, value)| (name, value.into())));
            let mut told = self.language.run(given)?;
            let scores = told.remove("logits").ok_or_else(|| lacks("logits"))?;
            let scores = last_row(&scores)?;
            // At first there is only the token that speech starts from.
            let said = if tokens.is_empty() {
                &[START]
            } else {
                &tokens[..]
            };
            let token = draw::next(scores, said, draw::uniform(chance));
            if token == STOP {
                break;
            }
            tokens.push(token);
            for name in names {
                let now = name.replacen(KNOWN, "present", 1);
                let value = told.remove(&now).ok_or_else(|| lacks(&now))?;
                known.push((name, value));
            }
            drop(told);
            embedded = self.embedded(vec![token])?;
            before = all;
        }
        Ok(tokens)
    }

    /// What the language Model takes `text` as, and after it the token that
    /// speech starts from.
    ///
    /// The network takes the last two tokens it is given for speech, and there
    /// it reads the end of a text as the start of speech. So that the text is
    /// whole it gets two of those, and the first is left out.
    fn embedded_text(&mut self, mut text: Vec<i64>, width: usize) -> Result<Vec<f32>, NoResult> {
        let text_ends = text.len() * width;
        text.extend([TEXT_ENDS; 2]);
        let mut embedded = self.embedded(text)?;
        if embedded.len() != text_ends + 2 * width {
            return Err(lacks("as many numbers as it should have"));
        }
        embedded.drain(text_ends..text_ends + width);
        Ok(embedded)
    }

    fn embedded(&mut self, tokens: Vec<i64>) -> Result<Vec<f32>, NoResult> {
        let mut told = self.embedding.run(vec![("input_ids", whole(tokens)?)])?;
        let embedded = told.remove("inputs_embeds");
        Ok(numbers(&embedded.ok_or_else(|| lacks("inputs_embeds"))?)?.numbers)
    }

    /// The sound of `tokens`.
    fn sound(
        &mut self,
        heard: &Heard,
        mut tokens: Vec<i64>,
        chance: &mut ChaCha20Rng,
    ) -> Result<Vec<f32>, NoResult> {
        tokens.retain(|&token| token < START);
        tokens.extend([SILENCE; SILENCES]);
        let own = tokens.len();
        let all: Vec<i64> = heard.tokens.iter().copied().chain(tokens).collect();
        // Two columns of 80 bands stand for each token, and its source of sound
        // has nine parts.
        let sizes = [
            [1, 80, 2 * own],
            [1, 80, 2 * all.len()],
            [1, 9, 1],
            [1, 9, EACH * own],
        ];
        if self.chances.len() != sizes.len() {
            return Err(lacks("the chances that are known"));
        }
        let kind = |name: &str| kind_of(self.decoder.inputs(), name);
        let mut given = vec![("speech_tokens".to_owned(), whole(all)?)];
        for (name, known) in [
            ("speaker_embeddings", &heard.speaker),
            ("speaker_features", &heard.sound),
        ] {
            let value = floats(&known.shape, &known.numbers, kind(name)?)?;
            given.push((name.to_owned(), value));
        }
        for (Chance { input, normal }, size) in self.chances.iter().zip(sizes) {
            let count = size.iter().product::<usize>();
            let drawn: Vec<f32> = match normal {
                true => StandardNormal
                    .sample_iter(&mut *chance)
                    .take(count)
                    .collect(),
                false => (0..count).map(|_| draw::uniform(chance) as f32).collect(),
            };
            given.push((input.clone(), floats(&size, &drawn, kind(input)?)?));
        }
        let mut told = self.decoder.run(given)?;
        let sound = told.remove("waveform").ok_or_else(|| lacks("waveform"))?;
        Ok(numbers(&sound)?.numbers)
    }
}

/// The chance that the `nth` piece of a text is said by. Each has its own, so
/// that one doesn't hang on how long those before it are.
pub(super) fn chance(seed: u64, nth: u64) -> ChaCha20Rng {
    let mut chance = ChaCha20Rng::seed_from_u64(seed);
    chance.set_stream(nth);
    chance
}

/// What the names of the inputs begin with by which a layer is given what it
/// knew.
const KNOWN: &str = "past_key_values";

/// The full name of the file of `task`'s build that begins with `name`.
fn file(task: &Task, name: &str) -> String {
    let files = &task.build.manifest.files;
    let found = files.iter().find(|file| file.name.starts_with(name));
    found
        .map(|file| file.name.clone())
        .unwrap_or_else(|| panic!("no weight file {name}"))
}

/// What a layer knows before anything was said: nothing, in the sizes that the
/// file gives.
fn nothing_known(input: &Outlet) -> Result<DynValue, NoResult> {
    let sizes = input.dtype().tensor_shape();
    let [_, heads, _, each] = sizes.map_or(&[][..], |sizes| &sizes[..]) else {
        return Err(lacks("the sizes of what it knows"));
    };
    let sizes = [1, *heads as usize, 0, *each as usize];
    let memory = Allocator::default();
    Ok(match element(input) {
        TensorElementType::Float16 => Tensor::<f16>::new(&memory, sizes)?.into_dyn(),
        _ => Tensor::<f32>::new(&memory, sizes)?.into_dyn(),
    })
}

fn element(input: &Outlet) -> TensorElementType {
    input
        .dtype()
        .tensor_type()
        .unwrap_or(TensorElementType::Float32)
}

fn kind_of(inputs: &[Outlet], name: &str) -> Result<TensorElementType, NoResult> {
    let found = inputs.iter().find(|input| input.name() == name);
    found.map(element).ok_or_else(|| lacks(name))
}

/// A row of whole numbers.
fn whole(numbers: Vec<i64>) -> Result<DynValue, NoResult> {
    Ok(Tensor::from_array(([1, numbers.len()], numbers))?.into_dyn())
}

/// `numbers` as the `kind` of float that an input takes.
fn floats(shape: &[usize], numbers: &[f32], kind: TensorElementType) -> Result<DynValue, NoResult> {
    Ok(match kind {
        TensorElementType::Float16 => {
            let numbers: Vec<f16> = numbers
                .iter()
                .map(|&number| f16::from_f32(number))
                .collect();
            Tensor::from_array((shape, numbers))?.into_dyn()
        }
        _ => Tensor::from_array((shape, numbers.to_vec()))?.into_dyn(),
    })
}

fn numbers(value: &DynValue) -> Result<Floats, NoResult> {
    let sizes = |shape: &Shape| shape.iter().map(|&size| size as usize).collect();
    Ok(match value.try_extract_tensor::<f32>() {
        Ok((shape, numbers)) => Floats {
            shape: sizes(shape),
            numbers: numbers.to_vec(),
        },
        Err(_) => {
            let (shape, numbers) = value.try_extract_tensor::<f16>()?;
            Floats {
                shape: sizes(shape),
                numbers: numbers.iter().map(|number| number.to_f32()).collect(),
            }
        }
    })
}

/// What the language Model says of the last token it was given: how likely
/// each is to come next.
fn last_row(scores: &DynValue) -> Result<Vec<f32>, NoResult> {
    let Floats { shape, numbers } = numbers(scores)?;
    let each = shape.last().copied().unwrap_or_default();
    if each <= STOP as usize || numbers.len() < each {
        return Err(lacks("a score for each token"));
    }
    Ok(numbers[numbers.len() - each..].to_vec())
}

fn lacks(what: &str) -> NoResult {
    JobFailure::other(format!("the Model's files lack {what}")).into()
}

fn unreadable(error: tokenizers::Error) -> NoResult {
    JobFailure::other(format!("the Model can't read the text: {error}")).into()
}
