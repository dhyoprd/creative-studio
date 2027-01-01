//! Word Timings: when each word of a text is said in a sound. They flow by
//! value and are not media, so they reach a Take only beside the sound they
//! are of.

use std::fmt;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::time::Rational;

/// One word and when it is said, in seconds from the start of the sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Word {
    /// As the text writes it, with the punctuation it has there.
    pub text: String,
    pub start: Rational,
    pub end: Rational,
}

/// The words said in one sound, in order. None ends before it starts, starts
/// before the one before it has ended, or lies outside the sound. They are
/// cheap to clone.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "Vec<Word>", into = "Vec<Word>")]
pub struct WordTimings(#[schemars(with = "Vec<Word>")] Arc<[Word]>);

/// Why something said of a sound can't be the times of its words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MistimedWords {
    #[error("the word {word:?} starts {} before the sound does", about(*early))]
    BeforeTheSound { word: String, early: Rational },
    #[error("the word {word:?} starts {} before the one before it has ended", about(*early))]
    Backwards { word: String, early: Rational },
    #[error("the word {word:?} ends {} before it starts", about(*early))]
    EndsFirst { word: String, early: Rational },
    #[error("the word {word:?} ends {} after the sound does", about(*late))]
    PastTheSound { word: String, late: Rational },
    #[error("the word {word:?} has times that can't be reckoned with")]
    Unreckonable { word: String },
}

/// `time` to the hundredth of a second.
fn about(time: Rational) -> String {
    format!("{:.2} s", time.num() as f64 / f64::from(time.den()))
}

impl WordTimings {
    /// How far off a Provider may be, in seconds, before what it says is
    /// refused: a tenth of a second. A compressed sound can end that much
    /// before or after what it was made from, and nobody sees a subtitle that
    /// is off by less.
    pub fn tolerance() -> Rational {
        Rational::new(1, 10).expect("ten isn't zero")
    }

    /// `words`, as somebody says they are in a sound that lasts `length`. Each
    /// time that is off by no more than [`WordTimings::tolerance`] is put
    /// right: at the start of the sound, at the end of it, or at the end of the
    /// word before.
    pub fn within(words: Vec<Word>, length: Rational) -> Result<WordTimings, MistimedWords> {
        WordTimings::corrected(words, Some(length), Self::tolerance())
    }

    pub fn words(&self) -> &[Word] {
        &self.0
    }

    fn corrected(
        mut words: Vec<Word>,
        length: Option<Rational>,
        tolerance: Rational,
    ) -> Result<WordTimings, MistimedWords> {
        let mut last = None;
        for word in &mut words {
            // By how much `time` is short of `least`, if that is too much.
            let behind = |time: Rational, least: Rational| -> Result<Option<Rational>, _> {
                if time >= least {
                    return Ok(None);
                }
                let by = least.checked_sub(time);
                let by = by.ok_or_else(|| MistimedWords::Unreckonable {
                    word: word.text.clone(),
                })?;
                Ok(Some(by).filter(|by| *by > tolerance))
            };
            let name = || word.text.clone();
            let earliest = last.unwrap_or(Rational::ZERO);
            if let Some(early) = behind(word.start, earliest)? {
                let word = name();
                return Err(match last {
                    None => MistimedWords::BeforeTheSound { word, early },
                    Some(_) => MistimedWords::Backwards { word, early },
                });
            }
            if let Some(early) = behind(word.end, word.start)? {
                return Err(MistimedWords::EndsFirst {
                    word: name(),
                    early,
                });
            }
            let latest = length.unwrap_or(word.end.max(word.start).max(earliest));
            for time in [word.start, word.end] {
                if let Some(late) = behind(latest, time)? {
                    return Err(MistimedWords::PastTheSound { word: name(), late });
                }
            }
            word.start = word.start.max(earliest).min(latest);
            word.end = word.end.max(word.start).min(latest);
            last = Some(word.end);
        }
        Ok(WordTimings(words.into()))
    }
}

/// Those that were stored, which nothing is off in.
impl TryFrom<Vec<Word>> for WordTimings {
    type Error = MistimedWords;

    fn try_from(words: Vec<Word>) -> Result<WordTimings, MistimedWords> {
        WordTimings::corrected(words, None, Rational::ZERO)
    }
}

impl From<WordTimings> for Vec<Word> {
    fn from(timings: WordTimings) -> Vec<Word> {
        timings.0.to_vec()
    }
}

/// Only how many there are, as what is said can fill a log.
impl fmt::Debug for WordTimings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WordTimings({} words)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In hundredths of a second.
    fn hundredths(time: i64) -> Rational {
        Rational::new(time, 100).unwrap()
    }

    fn words(times: &[[i64; 2]]) -> Vec<Word> {
        let word = |(index, [start, end]): (usize, &[i64; 2])| Word {
            text: format!("word{index}"),
            start: hundredths(*start),
            end: hundredths(*end),
        };
        times.iter().enumerate().map(word).collect()
    }

    /// What `times` in a sound of two seconds are put right to.
    fn within(times: &[[i64; 2]]) -> Result<Vec<Word>, MistimedWords> {
        let timings = WordTimings::within(words(times), hundredths(200));
        timings.map(|timings| timings.words().to_vec())
    }

    #[test]
    fn times_that_are_right_stay_as_they_are() {
        for right in [&[][..], &[[0, 50], [50, 50], [60, 200]]] {
            assert_eq!(within(right).unwrap(), words(right));
        }
    }

    #[test]
    fn what_is_off_by_a_tenth_of_a_second_is_put_right() {
        let off = [[-10, 50], [40, 60], [80, 70], [195, 210]];
        let right = [[0, 50], [50, 60], [80, 80], [195, 200]];
        assert_eq!(within(&off).unwrap(), words(&right));
        assert_eq!(within(&[[205, 210]]).unwrap(), words(&[[200, 200]]));
    }

    #[test]
    fn what_is_off_by_more_is_refused_and_says_what_is_wrong() {
        let why = |times| within(times).unwrap_err().to_string();
        assert_eq!(
            why(&[[-11, 50]]),
            "the word \"word0\" starts 0.11 s before the sound does"
        );
        assert_eq!(
            why(&[[0, 50], [39, 60]]),
            "the word \"word1\" starts 0.11 s before the one before it has ended"
        );
        assert_eq!(
            why(&[[50, 30]]),
            "the word \"word0\" ends 0.20 s before it starts"
        );
        assert_eq!(
            why(&[[0, 50], [150, 211]]),
            "the word \"word1\" ends 0.11 s after the sound does"
        );
    }

    #[test]
    fn what_is_stored_reads_back_and_never_out_of_order() {
        let timings = WordTimings::within(words(&[[0, 50], [50, 60]]), hundredths(60)).unwrap();
        let json = serde_json::to_string(&timings).unwrap();
        assert_eq!(serde_json::from_str::<WordTimings>(&json).unwrap(), timings);
        assert_eq!(format!("{timings:?}"), "WordTimings(2 words)");

        let backwards = serde_json::to_string(&words(&[[0, 50], [49, 60]])).unwrap();
        assert!(serde_json::from_str::<WordTimings>(&backwards).is_err());
    }
}
