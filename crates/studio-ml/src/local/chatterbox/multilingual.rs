//! Chatterbox Multilingual, which speaks the languages in [`LANGUAGES`]:
//! <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/mtl_tts.py>.
//!
//! The ONNX files are somebody else's, made of the publisher's first
//! multilingual network. Two things in them aren't as in the publisher's code
//! (#276). What the language network is told of the whole voice is always the
//! same, and what the decoder is told of it comes out otherwise, so what it says
//! is a little less like the recording. And nobody marks the sound, as with
//! Turbo. ADR-0023 says why we keep it so.

use icu_normalizer::DecomposingNormalizerBorrowed;
use ort::session::Session;
use ort::value::Tensor;

use studio_core::offered_language;

use super::text::punctuated;
use super::{BANDS, COLUMNS, Member, PLACES, START, draw, embedded, lacks, numbers, onnx, whole};
use crate::local::{NoResult, invalid};
use crate::onnx_runtime::DeviceTier;
use crate::weights::Lease;

/// What it speaks, of the languages that the publisher names. Three more need
/// their text prepared by what isn't here: Chinese by the keys that type each
/// character, Japanese by how its characters are read, and Hebrew by its
/// vowels. Without that they can't be understood (#276). Russian is without its
/// stresses, as the publisher's code is too unless another package is there. It
/// can be understood, but may stress a word that is spelt like another wrongly.
pub(in crate::local) const LANGUAGES: [&str; 20] = [
    "ar", "da", "de", "el", "en", "es", "fi", "fr", "hi", "it", "ko", "ms", "nl", "no", "pl", "pt",
    "ru", "sv", "sw", "tr",
];

/// How a text starts and ends, and what stands before it for how it is said.
const TEXT_STARTS: i64 = 255;
const TEXT_ENDS: i64 = 0;
const FEELING: i64 = 6563;
/// How much feeling it puts into it: what the publisher's code does unasked.
const FEELS: f32 = 0.5;
/// What the graph of the embedding adds to a text to say where each token
/// stands. It isn't among the outputs that the graph has.
const PLACES_ADDED: &str = "/text_pos_emb/Gather_output_0";

pub(super) struct Multilingual;

impl Member for Multilingual {
    fn embedding(
        &self,
        weights: &Lease,
        name: &str,
        tier: DeviceTier,
    ) -> Result<Session, NoResult> {
        onnx::open_graph_with(weights, name, tier, PLACES_ADDED)
    }

    /// As the publisher's `punc_norm` and tokenizer write it, with the language
    /// before it.
    fn written(&self, piece: &str, language: Option<&str>) -> Result<String, NoResult> {
        let asked =
            language.ok_or_else(|| invalid("it has to be told the language of the text"))?;
        let language = offered_language(LANGUAGES, asked);
        let language = language.ok_or_else(|| invalid(format!("it doesn't speak {asked}")))?;
        let marks = [
            ("...", ", "),
            ("…", ", "),
            (":", ","),
            (" - ", ", "),
            (";", ", "),
            ("—", "-"),
            ("–", "-"),
            (" ,", ","),
            ("“", "\""),
            ("”", "\""),
            ("‘", "'"),
            ("’", "'"),
        ];
        let ends = ['.', '!', '?', '-', ',', '、', '，', '。', '？', '！'];
        let piece = punctuated(piece, &marks, &ends);
        // Letters apart from their accents, and Korean ones from one another.
        let apart = DecomposingNormalizerBorrowed::new_nfkd();
        let piece = apart.normalize(&piece.to_lowercase()).into_owned();
        Ok(format!("[{language}]{piece}").replace(' ', "[SPACE]"))
    }

    /// Twice the same, but for the second time without the text. What that says
    /// of a token is what comes without having read anything.
    fn opening(&self, embedding: &mut Session, text: Vec<i64>) -> Result<Vec<Vec<f32>>, NoResult> {
        let tokens = [
            &[FEELING, TEXT_STARTS][..],
            &text,
            &[TEXT_ENDS, START, START],
        ]
        .concat();
        // The text is counted from its start, and speech from its own.
        let text = 1..tokens.len() - 2;
        let places = (0..tokens.len())
            .map(|at| if text.contains(&at) { at as i64 - 1 } else { 0 })
            .collect();
        let count = tokens.len();
        let mut told = embedding.run(given(tokens, places)?)?;
        let mut take = |name: &str| told.remove(name).ok_or_else(|| lacks(name));
        let with = numbers(&take("inputs_embeds")?)?.numbers;
        let places = numbers(&take(PLACES_ADDED)?)?.numbers;
        if with.len() != places.len() {
            return Err(lacks("a place for each token"));
        }
        let width = with.len() / count;
        let text = text.start * width..text.end * width;
        let mut without = with.clone();
        without[text.clone()].copy_from_slice(&places[text]);
        Ok(vec![with, without])
    }

    /// The network takes all up to the first [`TEXT_ENDS`] for text, and that
    /// is a token of speech as well. So there is one before it.
    fn said(
        &self,
        embedding: &mut Session,
        token: i64,
        place: usize,
    ) -> Result<Vec<f32>, NoResult> {
        let given = given(vec![TEXT_ENDS, token], vec![0, place as i64])?;
        let mut both = embedded(embedding, given)?;
        Ok(both.split_off(both.len() / 2))
    }

    fn drawn(&self, scores: Vec<Vec<f32>>, said: &[i64], at: f64) -> i64 {
        draw::multilingual(&scores[0], &scores[1], said, at)
    }

    fn sounded(&self, tokens: Vec<i64>) -> Vec<i64> {
        tokens
    }

    fn spectra(&self, _own: usize, all: usize) -> Vec<[usize; 3]> {
        vec![[1, BANDS, COLUMNS * all]]
    }

    /// The last one is noise, by the publisher's code.
    fn spoilt(&self) -> usize {
        1
    }
}

type Given = Vec<(&'static str, ort::value::DynValue)>;

fn given(tokens: Vec<i64>, places: Vec<i64>) -> Result<Given, NoResult> {
    let feels = Tensor::from_array(([1], vec![FEELS]))?;
    Ok(vec![
        ("input_ids", whole(tokens)?),
        (PLACES, whole(places)?),
        ("exaggeration", feels.into_dyn()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(piece: &str, language: Option<&str>) -> Option<String> {
        Multilingual.written(piece, language).ok()
    }

    #[test]
    fn a_text_is_written_as_it_learnt_to_read() {
        assert_eq!(
            written("Élodie a dit : « attends… » - puis rien", Some("fr")).unwrap(),
            "[fr]e\u{301}lodie[SPACE]a[SPACE]dit,[SPACE]«[SPACE]attends,[SPACE][SPACE]»,\
             [SPACE]puis[SPACE]rien."
        );
        // Korean letters by themselves, where a syllable ends in one or not.
        assert_eq!(
            written("등대!", Some("ko-KR")).unwrap(),
            "[ko]\u{1103}\u{1173}\u{11bc}\u{1103}\u{1162}!"
        );
    }

    #[test]
    fn it_has_to_be_told_a_language_that_it_speaks() {
        assert_eq!(written("Hei.", None), None);
        assert_eq!(written("Hei.", Some("xx")), None);
        assert!(written("Hi.", Some("EN")).is_some());
    }
}
