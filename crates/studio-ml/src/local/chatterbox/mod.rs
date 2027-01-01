//! The Chatterbox Models by Resemble AI: speech in the voice of somebody heard in
//! a recording, on ONNX Runtime.
//!
//! Each of their networks is in a file of its own. What goes on between them is
//! here, as in the publisher's code. What one of the Models does in its own way
//! is a [`Member`] of the family.
//!
//! 1. The encoder listens to the recording once for a whole Job.
//! 2. The language network goes on from that and from a text with the tokens of
//!    the speech, one at a time.
//! 3. The decoder makes the sound of them, out of noise.

mod draw;
mod multilingual;
mod text;
mod turbo;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use half::f16;
use ort::memory::Allocator;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Outlet, Shape, Tensor, TensorElementType};
use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::SeedableRng;
use rand_distr::{Distribution, StandardNormal};
use studio_core::{JobFailure, WeightFile, WeightFormat, WeightManifest};
use tokenizers::Tokenizer;

use super::graph::Chance;
use super::onnx;
use super::residents::PartKey;
use super::{NoResult, Task};
use crate::onnx_runtime::DeviceTier;
use crate::weights::Lease;
pub(super) use multilingual::LANGUAGES;
use multilingual::Multilingual;
pub(super) use text::{halves, length, pieces};
use turbo::Turbo;

/// The samples of a second of what it hears and says.
pub(super) const RATE: u32 = 24_000;
/// The shortest recording that says enough of a voice, in seconds. The
/// publisher's code refuses any that isn't longer.
pub(super) const SHORTEST: u32 = 5;
/// How much of it is listened to, in seconds. The publisher's decoder goes by
/// as much. Given more, the Model sounds less like the voice (#274).
pub(super) const HEARD: u32 = 10;
/// How loud the publisher's code makes a recording first, in LUFS.
pub(super) const LOUDNESS: f64 = -27.0;
/// About how many tokens it says a letter with.
pub(super) const TOKENS_PER_LETTER: f32 = 1.7;

/// The samples that one token of speech stands for.
const EACH: usize = 960;
/// The most tokens it says in one go: forty seconds.
const MOST: usize = 1000;

/// The token that speech starts from, and the one that it ends with. Those below
/// them are speech.
const START: i64 = 6561;
const STOP: i64 = 6562;
/// The bands of a spectrum, and the columns of it that stand for a token.
const BANDS: usize = 80;
const COLUMNS: usize = 2;
/// The parts that the source of a sound is drawn in.
const SOURCES: usize = 9;

/// The files of a build, by what their names begin with.
const TOKENIZER: &str = "tokenizer";
const ENCODER: &str = "speech_encoder";
const EMBEDDING: &str = "embed_tokens";
const LANGUAGE: &str = "language_model";
const DECODER: &str = "conditional_decoder";

/// A Model of the family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Turbo,
    Multilingual,
}

impl Kind {
    fn member(self) -> &'static dyn Member {
        match self {
            Kind::Turbo => &Turbo,
            Kind::Multilingual => &Multilingual,
        }
    }
}

/// What sets one of the Models apart from the others.
trait Member: Sync {
    /// `piece` with the marks and the letters that the Model learnt to read.
    fn written(&self, piece: &str, language: Option<&str>) -> Result<String, NoResult>;

    /// What the language network goes on from after the voice: the tokens of a
    /// `text` and the one that speech starts from. It goes on from each of the
    /// rows at once.
    fn opening(&self, embedding: &mut Session, text: Vec<i64>) -> Result<Vec<Vec<f32>>, NoResult>;

    /// What it goes on from after it said `token`, which is at `place` in the
    /// speech. That is the same for each row.
    fn said(&self, embedding: &mut Session, token: i64, place: usize)
    -> Result<Vec<f32>, NoResult>;

    /// The token at `at` of the way through all that may come next, as the
    /// `scores` of each row say how likely each is.
    fn drawn(&self, scores: Vec<Vec<f32>>, said: &[i64], at: f64) -> i64;

    /// The tokens that the decoder makes sound of, for those that were said.
    fn sounded(&self, tokens: Vec<i64>) -> Vec<i64>;

    /// The sizes of the noise that the decoder makes spectra of, for `own`
    /// tokens of speech and `all` with those of the recording.
    fn spectra(&self, own: usize, all: usize) -> Vec<[usize; 3]>;

    /// The tokens whose sound is left out at the end.
    fn spoilt(&self) -> usize;
}

/// What it heard of a voice.
pub(super) struct Heard {
    /// What the language network goes on from.
    prompt: Floats,
    /// What the decoder goes on from: the tokens of the recording, whose voice
    /// it is and how it sounds.
    tokens: Vec<i64>,
    voice: Floats,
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
    let mut encoder = onnx::open_graph(weights, &encoder, DeviceTier::Cpu)?;
    let kind = kind_of(encoder.inputs(), "audio_values")?;
    let sound = floats(&[1, sound.len()], sound, kind)?;
    let inputs = vec![("audio_values", sound)];
    onnx::run_while_wanted(task, &mut encoder, inputs, |mut heard| {
        let mut take = |name: &str| heard.remove(name).ok_or_else(|| lacks(name));
        let tokens = take("audio_tokens")?;
        Ok(Heard {
            prompt: numbers(&take("audio_features")?)?,
            tokens: tokens.try_extract_tensor::<i64>()?.1.to_vec(),
            voice: numbers(&take("speaker_embeddings")?)?,
            sound: numbers(&take("speaker_features")?)?,
        })
    })
}

/// What the file called `name` of a build is.
pub(crate) fn format_of(name: &str) -> WeightFormat {
    match name.rsplit_once('.') {
        Some((_, "onnx")) => WeightFormat::OnnxGraph,
        Some((_, "onnx_data")) => WeightFormat::OnnxData,
        Some((_, "json")) => WeightFormat::Tokenizer,
        _ => panic!("{name} is no file of a build"),
    }
}

/// The files of the networks that speak, which are loaded together.
fn of_talker(manifest: &WeightManifest) -> Vec<&WeightFile> {
    let parts = [EMBEDDING, LANGUAGE, DECODER];
    let files = manifest.files.iter();
    let files = files.filter(|file| parts.iter().any(|part| file.name.starts_with(part)));
    files.collect()
}

/// The bytes that the weights of those networks take.
pub(super) fn talker_size(manifest: &WeightManifest) -> u64 {
    of_talker(manifest).iter().map(|file| file.size).sum()
}

/// The Model, loaded as far as it takes to speak.
pub(super) struct Talker {
    member: &'static dyn Member,
    tokenizer: Tokenizer,
    embedding: Session,
    language: Session,
    decoder: Session,
    /// What the decoder is given of chance.
    chances: Vec<Chance>,
}

impl Talker {
    /// Loads it for `task`, unless it is still there. It speaks in `working`
    /// bytes of the device's memory beside its weights, and keeps them for as
    /// long as it is there, as ONNX Runtime gives none back before.
    pub fn open(
        task: &Task,
        kind: Kind,
        working: u64,
        weights: &Lease,
    ) -> Result<Arc<Mutex<Talker>>, NoResult> {
        task.go_on()?;
        let manifest = &task.build.manifest;
        let files = of_talker(manifest).into_iter();
        let key = PartKey {
            part: "what speaks",
            files: files.map(|file| file.sha256).collect(),
        };
        let bytes = talker_size(manifest) + working;
        let load = || {
            let here = task.compute.onnx_tier();
            let (decoder, chances) =
                onnx::open_graph_without_chance(weights, &file(task, DECODER), here)?;
            task.go_on()?;
            let language = onnx::open_graph(weights, &file(task, LANGUAGE), here)?;
            task.go_on()?;
            let tokenizer = Tokenizer::from_file(weights.path(&file(task, TOKENIZER)));
            let embedding = file(task, EMBEDDING);
            Ok(Mutex::new(Talker {
                member: kind.member(),
                tokenizer: tokenizer.map_err(unreadable)?,
                // A CPU would do for it. But there it would read from its file
                // for as long as it is loaded, which Windows lets nobody delete
                // meanwhile.
                embedding: match kind {
                    Kind::Turbo => onnx::open_graph(weights, &embedding, here)?,
                    Kind::Multilingual => {
                        onnx::open_graph_with(weights, &embedding, here, multilingual::PLACES)?
                    }
                },
                language,
                decoder,
                chances,
            }))
        };
        // Only then does the device give back the memory of what went.
        let freed = || Ok(task.compute.device.synchronize()?);
        task.compute.residents.get(&key, bytes, 0, freed, load)
    }

    /// The sound of `piece`, which is in `language`, in the voice that was
    /// `heard`, at [`RATE`]. It is the same for the same `chance`. None if it didn't say it, or not to the
    /// end: with another chance or a shorter piece it may. `step` is told how
    /// many tokens there are so far, and may end it.
    pub fn say(
        &mut self,
        task: &Task,
        heard: &Heard,
        (piece, language): (&str, Option<&str>),
        chance: &mut ChaCha20Rng,
        step: impl FnMut(usize) -> Result<(), NoResult>,
    ) -> Result<Option<Vec<f32>>, NoResult> {
        let written = self.member.written(piece, language)?;
        let text = self.tokenizer.encode(written, false).map_err(unreadable)?;
        let text = text.get_ids().iter().map(|&id| i64::from(id)).collect();
        let tokens = self.tokens(heard, text, chance, step)?;
        let sound = tokens.map(|tokens| self.sound(task, heard, tokens, chance));
        sound.transpose()
    }

    /// The tokens of somebody saying the tokens of a `text`, if they come to an
    /// end.
    fn tokens(
        &mut self,
        heard: &Heard,
        text: Vec<i64>,
        chance: &mut ChaCha20Rng,
        mut step: impl FnMut(usize) -> Result<(), NoResult>,
    ) -> Result<Option<Vec<i64>>, NoResult> {
        let width = *heard.prompt.shape.last().ok_or_else(|| lacks("a width"))?;
        let mut embedded = Vec::new();
        let openings = self.member.opening(&mut self.embedding, text)?;
        let rows = openings.len();
        for opening in openings {
            embedded.extend_from_slice(&heard.prompt.numbers);
            embedded.extend(opening);
        }

        let inputs: HashMap<String, TensorElementType> = (self.language.inputs().iter())
            .map(|input| (input.name().to_owned(), element(input)))
            .collect();
        let kind = |name: &str| inputs.get(name).copied().ok_or_else(|| lacks(name));
        // What each layer knows of all before, by the name of the input that it
        // goes into.
        let mut known: Vec<(String, DynValue)> = Vec::new();
        for input in self.language.inputs() {
            if input.name().starts_with(KNOWN) {
                known.push((input.name().to_owned(), nothing_known(input, rows)?));
            }
        }
        let (mut tokens, mut before) = (Vec::new(), 0);
        while tokens.len() < MOST {
            step(tokens.len())?;
            let new = embedded.len() / width / rows;
            let all = before + new;
            let embeds = floats(&[rows, new, width], &embedded, kind("inputs_embeds")?)?;
            let mask = Tensor::from_array(([rows, all], vec![1_i64; rows * all]))?;
            let mut given: Vec<(String, SessionInputValue)> = vec![
                ("inputs_embeds".to_owned(), embeds.into()),
                ("attention_mask".to_owned(), mask.into()),
            ];
            // Some networks count for themselves.
            if inputs.contains_key(PLACES) {
                let places = Vec::from_iter(before as i64..all as i64).repeat(rows);
                let places = Tensor::from_array(([rows, new], places))?;
                given.push((PLACES.to_owned(), places.into()));
            }
            let names: Vec<String> = known.iter().map(|(name, _)| name.clone()).collect();
            given.extend(known.drain(..).map(|(name, value)| (name, value.into())));
            let mut told = self.language.run(given)?;
            let scores = told.remove("logits").ok_or_else(|| lacks("logits"))?;
            let scores = last_rows(&scores, rows)?;
            let token = self.member.drawn(scores, &tokens, draw::uniform(chance));
            if token == STOP {
                return Ok((!tokens.is_empty()).then_some(tokens));
            }
            tokens.push(token);
            for name in names {
                let now = name.replacen(KNOWN, "present", 1);
                let value = told.remove(&now).ok_or_else(|| lacks(&now))?;
                known.push((name, value));
            }
            drop(told);
            embedded = self.member.said(&mut self.embedding, token, tokens.len())?;
            embedded = embedded.repeat(rows);
            before = all;
        }
        Ok(None)
    }

    /// The sound of `tokens`.
    fn sound(
        &mut self,
        task: &Task,
        heard: &Heard,
        mut tokens: Vec<i64>,
        chance: &mut ChaCha20Rng,
    ) -> Result<Vec<f32>, NoResult> {
        tokens.retain(|&token| token < START);
        let tokens = self.member.sounded(tokens);
        let own = tokens.len();
        let all: Vec<i64> = heard.tokens.iter().copied().chain(tokens).collect();
        // After the spectra, where each part of its source starts from, and the
        // breath in it.
        let mut sizes = self.member.spectra(own, all.len());
        sizes.extend([[1, SOURCES, 1], [1, SOURCES, EACH * own]]);
        if self.chances.len() != sizes.len() {
            return Err(lacks("the chances that are known"));
        }
        let spoilt = self.member.spoilt();
        let kind = |name: &str| kind_of(self.decoder.inputs(), name);
        let mut given = vec![("speech_tokens".to_owned(), whole(all)?)];
        for (name, known) in [
            ("speaker_embeddings", &heard.voice),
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
        onnx::run_while_wanted(task, &mut self.decoder, given, |mut told| {
            let sound = told.remove("waveform").ok_or_else(|| lacks("waveform"))?;
            let mut sound = numbers(&sound)?.numbers;
            // Something is left, however short it is.
            sound.truncate(own.saturating_sub(spoilt).max(1) * EACH);
            Ok(sound)
        })
    }
}

/// The chance that a piece is said by, the `nth` in a Job to be tried. Each has
/// its own, so that one doesn't hang on how long those before it are.
pub(super) fn chance(seed: u64, nth: u64) -> ChaCha20Rng {
    let mut chance = ChaCha20Rng::seed_from_u64(seed);
    chance.set_stream(nth);
    chance
}

/// The input for the places of what the language network is given.
const PLACES: &str = "position_ids";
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

/// What a layer knows of each of the `rows` before anything was said: nothing, in
/// the sizes that the file gives.
fn nothing_known(input: &Outlet, rows: usize) -> Result<DynValue, NoResult> {
    let sizes = input.dtype().tensor_shape();
    let [_, heads, _, each] = sizes.map_or(&[][..], |sizes| &sizes[..]) else {
        return Err(lacks("the sizes of what it knows"));
    };
    let sizes = [rows, *heads as usize, 0, *each as usize];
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

/// What the language network says of the last token of each of the `rows` it was
/// given: how likely each is to come next.
fn last_rows(scores: &DynValue, rows: usize) -> Result<Vec<Vec<f32>>, NoResult> {
    let Floats { shape, numbers } = numbers(scores)?;
    let each = shape.last().copied().unwrap_or_default();
    let row = numbers.len() / rows;
    if each <= STOP as usize || row < each {
        return Err(lacks("a score for each token"));
    }
    let rows = numbers.chunks(row).take(rows);
    Ok(rows.map(|row| row[row.len() - each..].to_vec()).collect())
}

/// What the graph of an embedding gives for what it is `given`.
fn embedded(
    embedding: &mut Session,
    given: Vec<(&'static str, DynValue)>,
) -> Result<Vec<f32>, NoResult> {
    let mut told = embedding.run(given)?;
    let embedded = told.remove("inputs_embeds");
    Ok(numbers(&embedded.ok_or_else(|| lacks("inputs_embeds"))?)?.numbers)
}

fn lacks(what: &str) -> NoResult {
    JobFailure::other(format!("the Model's files lack {what}")).into()
}

fn unreadable(error: tokenizers::Error) -> NoResult {
    JobFailure::other(format!("the Model can't read the text: {error}")).into()
}
