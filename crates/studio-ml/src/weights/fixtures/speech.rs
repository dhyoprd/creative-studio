//! Four networks that take and give what those of Chatterbox Turbo do, by the
//! same names, each with its tensors in a file beside it. They are far smaller
//! and say nothing anybody understands, but what they say can be told:
//!
//! - There are [`EACH`] tokens of speech for each token of the text.
//! - Each token sounds of its own pitch, which the voice changes a little.
//! - The voice is told by the pitch of the recording.
//!
//! Like the real ones, the first takes the last two tokens it gets for speech,
//! and the last draws noise of its own.

use super::Noise;
use super::onnx::{
    FLOAT, WHOLE, bytes, input, input_of, int, ints, model, node, number, output_of, sizes, tensor,
    whole,
};

/// How many tokens of speech it says each token of a text with.
pub const EACH: usize = 3;

/// The width of what the language Model takes. The first number says that it is
/// of a text, the second that it is of speech, and the rest is noise.
const WIDTH: usize = 8;
const REST: usize = WIDTH - 2;
/// The tokens below the one that speech starts from.
const TOKENS: usize = 6561;
/// How many short looks it takes at a recording, and how far apart.
const LOOKS: usize = 18;
const APART: usize = 4800;
/// How many rows it makes of a voice, and how many tokens of a recording.
const ROWS: usize = 3;
const HEARD: usize = 4;
/// The samples of a token.
const SAMPLES: usize = 960;

/// The tensors that go into the file beside the graph called `name`.
struct Beside {
    name: &'static str,
    data: Vec<u8>,
    noise: Noise,
}

impl Beside {
    fn of(name: &'static str) -> Beside {
        Beside {
            name,
            data: Vec::new(),
            noise: Noise(275),
        }
    }

    /// The tensor `name` of noise up to `most`.
    fn noise(&mut self, name: &str, sizes: &[usize], most: f32) -> Vec<u8> {
        let from = self.data.len();
        for _ in 0..sizes.iter().product() {
            let value = self.noise.number() * most;
            self.data.extend(value.to_le_bytes());
        }
        let said = |key: &str, value: String| {
            let entry = [bytes(1, key.as_bytes()), bytes(2, value.as_bytes())];
            bytes(13, &entry.concat())
        };
        let mut tensor: Vec<u8> = sizes.iter().flat_map(|&size| number(1, size)).collect();
        tensor.extend(number(2, FLOAT));
        tensor.extend(bytes(8, name.as_bytes()));
        tensor.extend(said("location", format!("{}_data", self.name)));
        tensor.extend(said("offset", from.to_string()));
        tensor.extend(said("length", (self.data.len() - from).to_string()));
        tensor.extend(number(14, 1));
        bytes(5, &tensor)
    }
}

/// The graph of the fixture called `name` and the file of its tensors, each
/// always the same.
fn network(name: &str) -> (Vec<u8>, Vec<u8>) {
    match name {
        "speech_encoder.onnx" => encoder(),
        "embed_tokens.onnx" => embedding(),
        "language_model.onnx" => language(),
        "conditional_decoder.onnx" => decoder(),
        _ => panic!("no such network: {name}"),
    }
}

pub(super) fn graph(name: &str) -> Vec<u8> {
    network(name).0
}

pub(super) fn tensors(name: &str) -> Vec<u8> {
    network(name).1
}

/// Attributes that only these take.
fn to(kind: usize) -> Vec<u8> {
    int("to", kind)
}

/// Looks at the recording at a few places, so that its pitch tells it from
/// others.
fn encoder() -> (Vec<u8>, Vec<u8>) {
    let mut beside = Beside::of("speech_encoder.onnx");
    let look = [ints("kernel_shape", &[32]), ints("strides", &[APART])].concat();
    let nodes = [
        node(
            "Unsqueeze",
            &["audio_values"],
            "channel",
            &ints("axes", &[1]),
        ),
        node("AveragePool", &["channel"], "all_looks", &look),
        node(
            "Slice",
            &["all_looks", "none", "looks", "last"],
            "seen",
            &[],
        ),
        node("MatMul", &["seen", "to_rows"], "rows_flat", &[]),
        node("Sin", &["rows_flat"], "rows_told", &[]),
        node("Reshape", &["rows_told", "in_rows"], "rows", &[]),
        node(
            "Concat",
            &["of_neither", "rows"],
            "audio_features",
            &int("axis", 2),
        ),
        node("Identity", &["heard"], "audio_tokens", &[]),
        node("MatMul", &["seen", "to_voice"], "voice_flat", &[]),
        node("Sin", &["voice_flat"], "voice_told", &[]),
        node(
            "Reshape",
            &["voice_told", "one_row"],
            "speaker_embeddings",
            &[],
        ),
        node("ReduceMean", &["voice_told"], "whole_voice", &[]),
        node(
            "Expand",
            &["whole_voice", "spectrum"],
            "speaker_features",
            &[],
        ),
    ];
    let rest = [
        beside.noise("to_rows", &[LOOKS, ROWS * REST], 40.0),
        beside.noise("to_voice", &[LOOKS, REST], 40.0),
        tensor("of_neither", &[1, ROWS, 2], &[0.0; ROWS * 2]),
        whole("heard", &[1, HEARD], &[10, 20, 30, 40]),
        sizes("none", &[0]),
        sizes("looks", &[LOOKS]),
        sizes("last", &[2]),
        sizes("in_rows", &[1, ROWS, REST]),
        sizes("one_row", &[1, REST]),
        sizes("spectrum", &[1, 2 * HEARD, 80]),
        input_of("audio_values", FLOAT, &[1, 0]),
        output_of("audio_features", FLOAT, &[1, ROWS, WIDTH]),
        output_of("audio_tokens", WHOLE, &[1, HEARD]),
        output_of("speaker_embeddings", FLOAT, &[1, REST]),
        output_of("speaker_features", FLOAT, &[1, 2 * HEARD, 80]),
    ];
    (model(&nodes, &rest), beside.data)
}

/// A wave of its own for each token, and before it what the token is of: of a
/// text, or of speech if it is one of the last two.
fn embedding() -> (Vec<u8>, Vec<u8>) {
    let mut beside = Beside::of("embed_tokens.onnx");
    let nodes = [
        node("Cast", &["input_ids"], "ids", &to(FLOAT)),
        node("Unsqueeze", &["ids"], "column", &ints("axes", &[2])),
        node("MatMul", &["column", "turns"], "turned", &[]),
        node("Sin", &["turned"], "waves", &[]),
        node("Shape", &["input_ids"], "size", &[]),
        node("Gather", &["size", "second"], "count", &[]),
        node("Range", &["zero", "count", "one"], "places", &[]),
        node("Sub", &["count", "two"], "text_ends", &[]),
        node("Less", &["places", "text_ends"], "before", &[]),
        node("Cast", &["before"], "flags", &to(FLOAT)),
        node("Reshape", &["flags", "upright"], "of_text", &[]),
        node("Sub", &["whole", "of_text"], "of_speech", &[]),
        node(
            "Concat",
            &["of_text", "of_speech", "waves"],
            "inputs_embeds",
            &int("axis", 2),
        ),
    ];
    let rest = [
        beside.noise("turns", &[1, REST], 3.0),
        whole("second", &[], &[1]),
        whole("zero", &[], &[0]),
        whole("one", &[], &[1]),
        whole("two", &[], &[2]),
        whole("upright", &[3], &[1, -1, 1]),
        tensor("whole", &[1], &[1.0]),
        input_of("input_ids", WHOLE, &[1, 0]),
        output_of("inputs_embeds", FLOAT, &[1, 0, WIDTH]),
    ];
    (model(&nodes, &rest), beside.data)
}

/// It knows the sum of all it was given, by which it scores the tokens. The end
/// comes first in line once there are [`EACH`] of speech for each of the text,
/// and at once if the mask and the places don't count what it knows.
fn language() -> (Vec<u8>, Vec<u8>) {
    let mut beside = Beside::of("language_model.onnx");
    let nodes = [
        node("Reshape", &["inputs_embeds", "in_heads"], "split", &[]),
        node("Transpose", &["split"], "new", &ints("perm", &[0, 2, 1, 3])),
        node(
            "Concat",
            &["past_key_values.0.key", "new"],
            "present.0.key",
            &int("axis", 2),
        ),
        node(
            "Concat",
            &["past_key_values.0.value", "new"],
            "present.0.value",
            &int("axis", 2),
        ),
        node(
            "ReduceSum",
            &["present.0.key"],
            "sums",
            &[ints("axes", &[2]), int("keepdims", 0)].concat(),
        ),
        node("Reshape", &["sums", "flat"], "sum", &[]),
        node("Slice", &["sum", "two", "all", "last"], "waves", &[]),
        node("Sin", &["waves"], "state", &[]),
        node("MatMul", &["state", "to_scores"], "scores", &[]),
        // How many of speech there are too many.
        node("MatMul", &["sum", "ends"], "over", &[]),
        node("Add", &["over", "less_half"], "over_by", &[]),
        // All that the mask counts, less the last place, is one.
        node("Cast", &["attention_mask"], "mask", &to(FLOAT)),
        node("Cast", &["position_ids"], "places", &to(FLOAT)),
        node("ReduceSum", &["mask"], "masked", &[]),
        node("ReduceMax", &["places"], "last_place", &[]),
        node("Sub", &["masked", "last_place"], "counted", &[]),
        node("Sub", &["counted", "one"], "miscounted", &[]),
        node("Abs", &["miscounted"], "wrong", &[]),
        node("Mul", &["wrong", "thousand"], "very_wrong", &[]),
        node("Add", &["over_by", "very_wrong"], "stop", &[]),
        node(
            "Concat",
            &["scores", "start", "stop"],
            "logits",
            &int("axis", 2),
        ),
    ];
    let mut ends = vec![0.0; WIDTH];
    (ends[0], ends[1]) = (-40.0 * EACH as f32, 40.0);
    let known = [1, 2, 0, WIDTH / 2];
    let rest = [
        beside.noise("to_scores", &[REST, TOKENS], 3.0),
        tensor("ends", &[WIDTH, 1], &ends),
        tensor("less_half", &[1], &[-20.0]),
        tensor("one", &[1], &[1.0]),
        tensor("thousand", &[1], &[1000.0]),
        tensor("start", &[1, 1, 1], &[-100.0]),
        whole("in_heads", &[4], &[1, -1, 2, WIDTH as i64 / 2]),
        sizes("flat", &[1, 1, WIDTH]),
        sizes("two", &[2]),
        sizes("all", &[WIDTH]),
        sizes("last", &[2]),
        input_of("inputs_embeds", FLOAT, &[1, 0, WIDTH]),
        input_of("attention_mask", WHOLE, &[1, 0]),
        input_of("position_ids", WHOLE, &[1, 0]),
        input_of("past_key_values.0.key", FLOAT, &known),
        input_of("past_key_values.0.value", FLOAT, &known),
        output_of("logits", FLOAT, &[1, 1, TOKENS + 2]),
        output_of("present.0.key", FLOAT, &known),
        output_of("present.0.value", FLOAT, &known),
    ];
    (model(&nodes, &rest), beside.data)
}

/// A sine for each token that isn't of the recording, and a little noise.
fn decoder() -> (Vec<u8>, Vec<u8>) {
    let mut beside = Beside::of("conditional_decoder.onnx");
    let (axis, all) = (int("axis", 0), int("keepdims", 0));
    let nodes = [
        // The spectrum of the recording has two columns for each of its tokens.
        node("Shape", &["speaker_features"], "spectrum", &[]),
        node("Slice", &["spectrum", "one", "two"], "columns", &[]),
        node("Div", &["columns", "two"], "heard", &[]),
        node(
            "Slice",
            &["speech_tokens", "heard", "many", "one"],
            "own",
            &[],
        ),
        node("Shape", &["own"], "own_size", &[]),
        node("Slice", &["own_size", "one", "two"], "own_count", &[]),
        node("Shape", &["speech_tokens"], "all_size", &[]),
        node("Slice", &["all_size", "one", "two"], "all_count", &[]),
        node("Mul", &["own_count", "two"], "own_columns", &[]),
        node("Mul", &["all_count", "two"], "all_columns", &[]),
        node("Mul", &["own_count", "samples"], "length", &[]),
        node("Concat", &["one", "bands", "own_columns"], "size_a", &axis),
        node("Concat", &["one", "bands", "all_columns"], "size_b", &axis),
        node("Concat", &["one", "parts", "length"], "size_c", &axis),
        node("ConstantOfShape", &["size_a"], "like_a", &[]),
        node("ConstantOfShape", &["size_b"], "like_b", &[]),
        node("ConstantOfShape", &["size_c"], "like_c", &[]),
        node("RandomNormalLike", &["like_a"], "noise_a", &[]),
        node("RandomNormalLike", &["like_b"], "noise_b", &[]),
        node("RandomUniform", &[], "phase", &ints("shape", &[1, 9, 1])),
        node("RandomNormalLike", &["like_c"], "noise_c", &[]),
        node("ReduceMean", &["noise_a"], "mean_a", &all),
        node("ReduceMean", &["noise_b"], "mean_b", &all),
        node("Add", &["noise_c", "phase"], "source", &[]),
        node(
            "ReduceMean",
            &["source"],
            "breath",
            &[ints("axes", &[1]), all.clone()].concat(),
        ),
        // The tones.
        node("Cast", &["own"], "tokens", &to(FLOAT)),
        node("MatMul", &["speaker_embeddings", "to_pitch"], "pitch", &[]),
        node("Add", &["tokens", "pitch"], "pitches", &[]),
        node("Unsqueeze", &["pitches"], "upright", &ints("axes", &[2])),
        node("MatMul", &["upright", "times"], "turns", &[]),
        node("Sin", &["turns"], "tones", &[]),
        node("Concat", &["one", "length"], "flat", &axis),
        node("Reshape", &["tones", "flat"], "loud", &[]),
        node("Mul", &["loud", "quarter"], "tone", &[]),
        node("Add", &["mean_a", "mean_b"], "means", &[]),
        node("Add", &["breath", "means"], "air", &[]),
        node("Mul", &["air", "hundredth"], "hiss", &[]),
        node("Add", &["tone", "hiss"], "waveform", &[]),
    ];
    // From 100 Hz on, and a tenth of one for each token.
    let times: Vec<f32> = (0..SAMPLES).map(|at| at as f32 / 24_000.0 * 0.5).collect();
    let rest = [
        beside.noise("to_pitch", &[REST, 1], 300.0),
        tensor("times", &[1, SAMPLES], &times),
        tensor("quarter", &[1], &[0.25]),
        tensor("hundredth", &[1], &[0.01]),
        sizes("one", &[1]),
        sizes("two", &[2]),
        sizes("many", &[1 << 40]),
        sizes("samples", &[SAMPLES]),
        sizes("bands", &[80]),
        sizes("parts", &[9]),
        input_of("speech_tokens", WHOLE, &[1, 0]),
        input("speaker_embeddings", &[1, REST]),
        input_of("speaker_features", FLOAT, &[1, 0, 80]),
        output_of("waveform", FLOAT, &[1, 0]),
    ];
    (model(&nodes, &rest), beside.data)
}
