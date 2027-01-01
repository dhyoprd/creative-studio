//! Turns ElevenLabs' times of single characters into those of words.
//!
//! Most scripts put spaces between words, and a word is then what is between
//! two of them, with its punctuation. Chinese, Japanese, Thai and a few others
//! don't, and there ICU's dictionaries and models find the words.

use std::ops::Range;

use icu_segmenter::WordSegmenter;
use icu_segmenter::options::WordBreakInvariantOptions;
use serde::Deserialize;
use studio_core::{Rational, Word};

/// When each character of a text is spoken. The lists are equally long.
/// <https://elevenlabs.io/docs/api-reference/text-to-speech/convert-with-timestamps>
#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct CharAlignment {
    pub characters: Vec<String>,
    pub character_start_times_seconds: Vec<f64>,
    pub character_end_times_seconds: Vec<f64>,
}

/// A character, and from when to when it is spoken, in seconds.
#[derive(Debug, Clone, Copy)]
struct TimedChar {
    ch: char,
    start: f64,
    end: f64,
}

/// `text` without what the Model reads as an instruction, which nobody says.
pub(super) fn without_tags(text: &str) -> String {
    let chars = Vec::from_iter(text.chars());
    let (mut said, mut at) = (String::new(), 0);
    while let Some(&next) = chars.get(at) {
        let tag = tag_length(chars[at..].iter().copied());
        // What is on both sides of a tag isn't one word.
        said.push(if tag.is_some() { ' ' } else { next });
        at += tag.unwrap_or(1);
    }
    said.trim().to_owned()
}

/// The words of `text`, by the times `found` for what is left of it
/// [`without_tags`]. If those turn out to be of another text, the words are of
/// that one.
pub(super) fn words_along(found: &CharAlignment, text: &str) -> Vec<Word> {
    let found = timed(found);
    let along = matched(&found, text).map(fill_gaps);
    words_of(&along.unwrap_or(found))
}

/// The characters of `text`, each with its time if it was `found`. The Model may
/// pass over what isn't heard, such as a space or a dash, but if something was
/// found that `text` doesn't have there is nothing to match.
fn matched(found: &[TimedChar], text: &str) -> Option<Vec<(char, Option<TimedChar>)>> {
    let chars = Vec::from_iter(text.chars());
    let mut found = found.iter().copied().peekable();
    let mut matched = Vec::with_capacity(chars.len());
    while let Some(&ch) = chars.get(matched.len()) {
        if let Some(length) = tag_length(chars[matched.len()..].iter().copied()) {
            let tag = &chars[matched.len()..][..length];
            matched.extend(tag.iter().map(|&ch| (ch, None)));
            continue;
        }
        if !ch.is_whitespace() {
            while found.next_if(|next| next.ch.is_whitespace()).is_some() {}
        }
        let time = found.next_if(|next| next.ch.to_lowercase().eq(ch.to_lowercase()));
        matched.push((ch, time));
    }
    let is_all = found.all(|left| left.ch.is_whitespace());
    is_all.then_some(matched)
}

/// `chars` with a time for each. One that has none gets a moment: at the start
/// of what comes next in the same word, or else at the end of what came before.
fn fill_gaps(mut chars: Vec<(char, Option<TimedChar>)>) -> Vec<TimedChar> {
    let moment = |ch: char, at: f64| TimedChar {
        ch,
        start: at,
        end: at,
    };
    let mut next = None;
    for (ch, time) in chars.iter_mut().rev() {
        if ch.is_whitespace() {
            next = None;
        } else {
            *time = time.or(next.map(|start| moment(*ch, start)));
            next = time.map(|timed| timed.start);
        }
    }
    let mut last = 0.0;
    let filled = chars.into_iter().map(|(ch, time)| {
        let timed = time.map_or(moment(ch, last), |timed| TimedChar { ch, ..timed });
        last = timed.end;
        timed
    });
    filled.collect()
}

/// The words of `alignment`, without what the Model reads as an instruction,
/// such as `[whispers]`. None if nothing is left to say.
pub(super) fn to_words(alignment: &CharAlignment) -> Vec<Word> {
    words_of(&timed(alignment))
}

fn words_of(chars: &[TimedChar]) -> Vec<Word> {
    let mut words: Vec<Vec<TimedChar>> = Vec::new();
    let mut token = Vec::new();
    let mut follows_tag = false;
    let mut at = 0;
    while let Some(&next) = chars.get(at) {
        let tag = tag_length(chars[at..].iter().map(|timed| timed.ch));
        if tag.is_some() || is_separator(next.ch) {
            add(&mut words, std::mem::take(&mut token), follows_tag);
            follows_tag = tag.is_some();
        } else {
            token.push(next);
        }
        at += tag.unwrap_or(1);
    }
    add(&mut words, token, follows_tag);
    words.iter().map(|word| to_word(word)).collect()
}

/// Adds the words of `token`, which has no spaces. What is left of a sentence
/// behind a tag, such as the full stop of `No [sighs].`, belongs to the word
/// before it.
fn add(words: &mut Vec<Vec<TimedChar>>, token: Vec<TimedChar>, follows_tag: bool) {
    if token.is_empty() {
        return;
    }
    if follows_tag
        && !token.iter().any(|timed| timed.ch.is_alphanumeric())
        && let Some(last) = words.last_mut()
    {
        last.extend(token);
        return;
    }
    let text: String = token.iter().map(|timed| timed.ch).collect();
    let mut left = token.into_iter();
    for range in within(&text) {
        let length = text[range].chars().count();
        words.push(left.by_ref().take(length).collect());
    }
}

/// Where the words of `token` are, which has no spaces. Together they are all
/// of it.
fn within(token: &str) -> Vec<Range<usize>> {
    let whole = || {
        vec![Range {
            start: 0,
            end: token.len(),
        }]
    };
    if !token.chars().any(is_spaceless) {
        return whole();
    }
    let segmenter = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let mut words: Vec<Range<usize>> = Vec::new();
    let mut from = 0;
    // Whether the last of `words` has more than punctuation.
    let mut is_said = false;
    for (to, kind) in segmenter.segment_str(token).iter_with_word_type().skip(1) {
        let segment = &token[from..to];
        let starts_word = match kind.is_word_like() {
            // `3-D` in the middle of Chinese is one word, as it is in English.
            true => {
                let before = token[..from].chars().next_back();
                before.is_some_and(is_spaceless) || segment.starts_with(is_spaceless)
            }
            false => segment.starts_with(OPENING),
        };
        match words.last_mut() {
            Some(last) if !(is_said && starts_word) => last.end = to,
            _ => {
                words.push(from..to);
                is_said = false;
            }
        }
        is_said |= kind.is_word_like();
        from = to;
    }
    words
}

/// What belongs to the word after it.
const OPENING: &[char] = &[
    '「', '『', '（', '【', '《', '〈', '〔', '［', '｛', '“', '‘', '(', '[', '{',
];

/// Whether `ch` is of a script that puts no spaces between words.
fn is_spaceless(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x0E00..=0x0EFF // Thai and Lao
            | 0x0F00..=0x0FFF // Tibetan
            | 0x1000..=0x109F // Burmese
            | 0x1780..=0x17FF // Khmer
            | 0x3005..=0x3007 // 々, 〆 and 〇
            | 0x3040..=0x30FF // Hiragana and Katakana
            | 0x31F0..=0x31FF // small Katakana
            | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF // Han
            | 0xFF66..=0xFF9F // narrow Katakana
    )
}

/// Whether `ch` ends a word: a space, or the one without width that may mark
/// the end of a word in Thai and Khmer.
fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{200B}'
}

/// How many of `chars` the tag in front of them has, if there is one.
fn tag_length(mut chars: impl Iterator<Item = char>) -> Option<usize> {
    if chars.next() != Some('[') {
        return None;
    }
    let mut rest = chars.enumerate();
    let (length, end) = rest.find(|(_, ch)| matches!(ch, '[' | ']' | '\n' | '\r'))?;
    (length > 0 && end == ']').then_some(length + 2)
}

fn timed(alignment: &CharAlignment) -> Vec<TimedChar> {
    let times = alignment.character_start_times_seconds.iter();
    let times = times.zip(&alignment.character_end_times_seconds);
    let characters = alignment.characters.iter().zip(times);
    characters
        .flat_map(|(text, (&start, &end))| text.chars().map(move |ch| TimedChar { ch, start, end }))
        .collect()
}

fn to_word(chars: &[TimedChar]) -> Word {
    let start = chars
        .iter()
        .map(|timed| timed.start)
        .fold(f64::MAX, f64::min);
    let end = chars.iter().map(|timed| timed.end).fold(start, f64::max);
    Word {
        text: chars.iter().map(|timed| timed.ch).collect(),
        start: to_rational(start),
        end: to_rational(end),
    }
}

/// `seconds`, to the millisecond.
fn to_rational(seconds: f64) -> Rational {
    Rational::new((seconds * 1000.0).round() as i64, 1000).expect("1000 isn't 0")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text`, each character of which takes a tenth of a second.
    fn even(text: &str) -> CharAlignment {
        let tenths = |from: usize| move |at: usize| (at + from) as f64 / 10.0;
        let length = text.chars().count();
        CharAlignment {
            characters: text.chars().map(String::from).collect(),
            character_start_times_seconds: (0..length).map(tenths(0)).collect(),
            character_end_times_seconds: (0..length).map(tenths(1)).collect(),
        }
    }

    fn texts(text: &str) -> Vec<String> {
        let words = to_words(&even(text));
        words.into_iter().map(|word| word.text).collect()
    }

    fn tenths(tenths: i64) -> Rational {
        Rational::new(tenths, 10).unwrap()
    }

    #[test]
    fn a_word_is_what_is_between_two_spaces() {
        let words = to_words(&even("Hello, world!"));
        let times: Vec<_> = words.iter().map(|word| (word.start, word.end)).collect();

        assert_eq!(texts("Hello, world!"), ["Hello,", "world!"]);
        assert_eq!(times, [(tenths(0), tenths(6)), (tenths(7), tenths(13))]);
        for (text, words) in [
            (
                "Don't stop - the ’90s",
                &["Don't", "stop", "-", "the", "’90s"][..],
            ),
            ("„Hallo“ sagte Ada.", &["„Hallo“", "sagte", "Ada."]),
            ("안녕 하세요?", &["안녕", "하세요?"]),
            ("مرحبا بالعالم", &["مرحبا", "بالعالم"]),
        ] {
            assert_eq!(texts(text), words, "{text}");
        }
    }

    #[test]
    fn a_tag_is_in_no_word() {
        for (text, words) in [
            (
                "[whispers] Hello [laughs softly] world!",
                &["Hello", "world!"][..],
            ),
            ("Hi[sighs]there", &["Hi", "there"]),
            ("No way [gasps].", &["No", "way."]),
            ("[sighs]", &[]),
            ("", &[]),
            // Nothing closes it, so it is no tag.
            ("a [ b", &["a", "[", "b"]),
            ("x[] y", &["x[]", "y"]),
        ] {
            assert_eq!(texts(text), words, "{text}");
        }
        let words = to_words(&even("[whispers] Hi"));
        assert_eq!((words[0].start, words[0].end), (tenths(11), tenths(13)));
    }

    #[test]
    fn a_text_without_its_tags_is_what_is_said() {
        assert_eq!(without_tags("[sighs] No,[softly]no."), "No, no.");
        assert_eq!(without_tags("a [ b"), "a [ b");
    }

    /// The Model that found the times may pass over what isn't heard.
    #[test]
    fn times_go_along_with_the_text_they_were_found_for() {
        let words = |found: &str, text: &str| {
            let words = words_along(&even(found), text).into_iter();
            let words = words.map(|word| (word.text, word.start, word.end));
            words.collect::<Vec<_>>()
        };
        let word = |text: &str, start, end| (text.to_owned(), tenths(start), tenths(end));

        for (found, text, expected) in [
            ("No way", "No way", [word("No", 0, 2), word("way", 3, 6)]),
            ("Noway", "No way", [word("No", 0, 2), word("way", 2, 5)]),
            (
                "no way",
                "“No way!”",
                [word("“No", 0, 2), word("way!”", 3, 6)],
            ),
            (
                "No way  .",
                "No way [gasps].",
                [word("No", 0, 2), word("way.", 3, 9)],
            ),
            (
                "No way",
                "No[now]way",
                [word("No", 0, 2), word("way", 3, 6)],
            ),
            // It is another text, so it goes by its own characters.
            ("No day", "No way", [word("No", 0, 2), word("day", 3, 6)]),
        ] {
            assert_eq!(words(found, text), expected, "{found} for {text}");
        }
    }

    #[test]
    fn a_script_without_spaces_has_words_too() {
        for (text, words) in [
            ("「你好」，世界！", &["「你好」，", "世界！"][..]),
            ("你好“世界”。", &["你好", "“世界”。"]),
            ("そうです。はい。", &["そう", "です。", "はい。"]),
            (
                "私はコーヒーを飲みます。",
                &["私", "は", "コーヒー", "を", "飲", "み", "ます。"],
            ),
            ("สวัสดีชาวโลก", &["สวัสดี", "ชาว", "โลก"]),
            ("Hello世界!", &["Hello", "世界!"]),
            ("一台3-D打印机", &["一台", "3-D", "打印", "机"]),
        ] {
            assert_eq!(texts(text), words, "{text}");
        }
        let words = to_words(&even("「你好」，世界！"));
        assert_eq!((words[0].start, words[0].end), (tenths(0), tenths(5)));
        assert_eq!((words[1].start, words[1].end), (tenths(5), tenths(8)));
    }

    /// Nothing that is written as one is cut in two, and nothing is lost.
    #[test]
    fn a_written_character_stays_whole() {
        for text in ["ខ្មែរ។", "မြန်မာစာ။", "น้ำ", "བོད་སྐད་", "ພາສາລາວ"]
        {
            let words = texts(text);

            assert_eq!(words.concat(), text);
            for word in words {
                let first = word.chars().next().unwrap();
                assert!(first.is_alphanumeric(), "{text}: {word}");
                assert!(
                    !"\u{17D2}\u{1039}\u{0E33}".contains(first),
                    "{text}: {word}"
                );
            }
        }
        assert_eq!(texts("ไทย\u{200B}ไทย"), ["ไทย", "ไทย"]);
    }
}
