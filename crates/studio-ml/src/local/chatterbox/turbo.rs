//! Chatterbox Turbo, which speaks English:
//! <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/tts_turbo.py>.
//!
//! It gives what the publisher's code gives, but for two things that the files
//! leave out (#274). The language network hears six seconds of the recording and
//! not fifteen, and what it is told of the whole voice is always the same. And
//! nobody marks the sound: the publisher's code adds a watermark after the last
//! network.

use ort::session::Session;

use super::text::punctuated;
use super::{BANDS, COLUMNS, Member, draw, embedded, onnx, whole};
use crate::local::NoResult;
use crate::onnx_runtime::DeviceTier;
use crate::weights::Lease;

/// The token that a text ends with.
const TEXT_ENDS: i64 = 50_256;
/// The token of silence.
const SILENCE: i64 = 4299;

pub(super) struct Turbo;

impl Member for Turbo {
    fn embedding(
        &self,
        weights: &Lease,
        name: &str,
        tier: DeviceTier,
    ) -> Result<Session, NoResult> {
        onnx::open_graph(weights, name, tier)
    }

    /// As the publisher's `punc_norm` writes it. Whatever language the text is
    /// in, it is read as English.
    fn written(&self, piece: &str, _language: Option<&str>) -> Result<String, NoResult> {
        let marks = [
            ("…", ", "),
            (":", ","),
            ("—", "-"),
            ("–", "-"),
            (" ,", ","),
            ("“", "\""),
            ("”", "\""),
            ("‘", "'"),
            ("’", "'"),
        ];
        let piece = punctuated(piece, &marks, &['.', '!', '?', '-', ',']);
        let mut letters = piece.chars();
        Ok(match letters.next() {
            Some(first) if first.is_lowercase() => first.to_uppercase().chain(letters).collect(),
            _ => piece,
        })
    }

    /// The network takes the last two tokens it is given for speech, and there
    /// it reads the end of a text as the start of speech. So that the text is
    /// whole it gets two of those, and the first is left out.
    fn opening(
        &self,
        embedding: &mut Session,
        mut text: Vec<i64>,
    ) -> Result<Vec<Vec<f32>>, NoResult> {
        let count = text.len() + 2;
        text.extend([TEXT_ENDS; 2]);
        let mut embedded = self.embedded(embedding, text)?;
        let width = embedded.len() / count;
        let text_ends = embedded.len() - 2 * width;
        embedded.drain(text_ends..text_ends + width);
        Ok(vec![embedded])
    }

    fn said(
        &self,
        embedding: &mut Session,
        token: i64,
        _place: usize,
    ) -> Result<Vec<f32>, NoResult> {
        self.embedded(embedding, vec![token])
    }

    fn drawn(&self, mut scores: Vec<Vec<f32>>, said: &[i64], at: f64) -> i64 {
        draw::turbo(scores.swap_remove(0), said, at)
    }

    /// Its sound ends with silence.
    fn sounded(&self, mut tokens: Vec<i64>) -> Vec<i64> {
        tokens.extend([SILENCE; 3]);
        tokens
    }

    /// One for the spectrum of what is said, and one for that of all.
    fn spectra(&self, own: usize, all: usize) -> Vec<[usize; 3]> {
        vec![[1, BANDS, COLUMNS * own], [1, BANDS, COLUMNS * all]]
    }

    fn spoilt(&self) -> usize {
        0
    }
}

impl Turbo {
    fn embedded(&self, embedding: &mut Session, tokens: Vec<i64>) -> Result<Vec<f32>, NoResult> {
        embedded(embedding, vec![("input_ids", whole(tokens)?)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_written_as_it_learnt_to_read() {
        let written = |piece| Turbo.written(piece, None).ok().unwrap();
        assert_eq!(
            written("she said: “wait… here” — and he didn’t"),
            "She said, \"wait,  here\" - and he didn't."
        );
        assert_eq!(written("Nobody saw him go out!"), "Nobody saw him go out!");
    }
}
