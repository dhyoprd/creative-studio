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

/// Why something said of a sound can't be the times of its words. By how much
/// is in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MistimedWords {
    #[error("there are none")]
    Missing,
    #[error("the word {word:?} starts {early} ms before the sound does")]
    BeforeTheSound { word: String, early: u64 },
    #[error("the word {word:?} is {early} ms ahead of the end of the one before it")]
    Backwards { word: String, early: u64 },
    #[error("the word {word:?} ends {early} ms before it starts")]
    EndsFirst { word: String, early: u64 },
    #[error("the word {word:?} goes on for {late} ms after the sound has ended")]
    PastTheSound { word: String, late: u64 },
}

/// By how many milliseconds `time` is short of `least`, if that is more than
/// `tolerance`. It is exact however finely either is given.
fn behind(time: Rational, least: Rational, tolerance: Rational) -> Option<u64> {
    let whole = |time: Rational| (i128::from(time.num()), i128::from(time.den()));
    let [(time, per), (least, least_per), (most, most_per)] = [time, least, tolerance].map(whole);
    let by = least * per - time * least_per;
    let per = per * least_per;
    let too_much = by * most_per > most * per;
    too_much.then(|| u64::try_from((by * 1000 + per - 1) / per).unwrap_or(u64::MAX))
}

impl WordTimings {
    /// How far off a Provider may be, in seconds, before what it says is
    /// refused: a tenth of a second. A compressed sound can end that much
    /// before or after what it was made from, and nobody notices a word that
    /// is off by less.
    pub fn tolerance() -> Rational {
        Rational::new(1, 10).expect("ten isn't zero")
    }

    /// `words`, as somebody says they are in a sound that lasts `length`. Each
    /// time that is off by no more than [`WordTimings::tolerance`] is put
    /// right: at the start of the sound, at the end of it, or at the end of the
    /// word before. No words at all say nothing of a sound.
    pub fn within(words: Vec<Word>, length: Rational) -> Result<WordTimings, MistimedWords> {
        if words.is_empty() {
            return Err(MistimedWords::Missing);
        }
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
            let earliest = last.unwrap_or(Rational::ZERO);
            let latest = length.unwrap_or(word.end.max(word.start).max(earliest));
            let behind = |time, least| behind(time, least, tolerance);
            let name = || word.text.clone();
            let early = behind(word.start, earliest).or_else(|| behind(word.end, earliest));
            if let Some(early) = early {
                let word = name();
                return Err(match last {
                    None => MistimedWords::BeforeTheSound { word, early },
                    Some(_) => MistimedWords::Backwards { word, early },
                });
            }
            if let Some(early) = behind(word.end, word.start) {
                let word = name();
                return Err(MistimedWords::EndsFirst { word, early });
            }
            if let Some(late) = behind(latest, word.start.max(word.end)) {
                let word = name();
                return Err(MistimedWords::PastTheSound { word, late });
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
        let right = [[0, 50], [50, 50], [60, 200]];
        assert_eq!(within(&right).unwrap(), words(&right));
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
        assert_eq!(why(&[]), "there are none");
        assert_eq!(
            why(&[[-11, 50]]),
            "the word \"word0\" starts 110 ms before the sound does"
        );
        let ahead = "the word \"word1\" is 110 ms ahead of the end of the one before it";
        assert_eq!(why(&[[0, 50], [39, 60]]), ahead);
        assert_eq!(why(&[[0, 50], [45, 39]]), ahead);
        assert_eq!(
            why(&[[50, 30]]),
            "the word \"word0\" ends 200 ms before it starts"
        );
        assert_eq!(
            why(&[[0, 50], [150, 211]]),
            "the word \"word1\" goes on for 110 ms after the sound has ended"
        );
    }

    #[test]
    fn times_are_held_against_each_other_however_finely_they_are_given() {
        let length = Rational::new(44_101, 44_100).unwrap();
        let word = |end| Word {
            text: "one".to_owned(),
            start: Rational::ZERO,
            end,
        };
        let nanos = |nanos| word(Rational::new(nanos, 1_000_000_000).unwrap());

        let just_past = WordTimings::within(vec![nanos(1_000_022_677)], length).unwrap();
        assert_eq!(just_past.words(), [word(length)]);
        let too_far = WordTimings::within(vec![nanos(1_100_022_677)], length);
        let late = MistimedWords::PastTheSound {
            word: "one".to_owned(),
            late: 101,
        };
        assert_eq!(too_far, Err(late));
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
