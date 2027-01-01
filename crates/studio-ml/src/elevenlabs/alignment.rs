//! Converts ElevenLabs' character-level speech timings into [`Word`] timings.
//!
//! - Audio tags the Model reads into text, such as `[whispers]` or `[laughs]`,
//!   and SSML `<break ...>` tags are left out of the words while keeping the
//!   surrounding word boundaries.
//! - Scripts that separate words with spaces keep each whitespace-delimited
//!   token together (including its punctuation).
//! - Scripts that write without spaces are broken into the finest meaningful
//!   units the character timings support: each CJK ideograph on its own, runs
//!   of Hiragana or Katakana separated at script transitions, and base+mark
//!   clusters (with preposed Thai/Lao vowels attached) for Southeast Asian
//!   and Tibetan scripts.

use serde::Deserialize;
use studio_core::{Rational, Word};

/// Character-level alignment as returned by ElevenLabs'
/// `/v1/text-to-speech/{voice_id}/with-timestamps`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(super) struct CharAlignment {
    pub characters: Vec<String>,
    pub character_start_times_seconds: Vec<f64>,
    pub character_end_times_seconds: Vec<f64>,
}

impl CharAlignment {
    pub(super) fn is_empty(&self) -> bool {
        self.characters.is_empty()
            || self.character_start_times_seconds.is_empty()
            || self.character_end_times_seconds.is_empty()
    }
}

/// One timed Unicode scalar value from ElevenLabs' alignment arrays.
#[derive(Debug, Clone, Copy)]
struct TimedChar {
    ch: char,
    start: f64,
    end: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    /// Whitespace: always ends a word.
    Space,
    /// Space-delimited scripts (Latin, Cyrillic, Arabic, Hangul, digits, etc.).
    Spaced,
    /// CJK ideographs: each ideograph is its own unit.
    Han,
    /// Japanese Hiragana: groups into a run, breaks at script changes.
    Hiragana,
    /// Japanese Katakana: groups into a run, breaks at script changes.
    Katakana,
    /// Spaceless abugidas (Thai, Lao, Khmer, Myanmar, Tibetan): base + marks.
    Cluster,
    /// Opening punctuation that leads into the following CJK/cluster word.
    CjkOpen,
    /// Closing/trailing punctuation that attaches to the preceding word.
    CjkClose,
}

/// Converts ElevenLabs' character timings into [`Word`] timings.
pub(super) fn to_words(alignment: &CharAlignment) -> Vec<Word> {
    let entries = flatten(alignment);
    if entries.is_empty() {
        return Vec::new();
    }

    let mut words: Vec<Word> = Vec::new();
    let mut current_text = String::new();
    let mut current_start: f64 = 0.0;
    let mut current_end: f64 = 0.0;
    let mut current_script: Option<Script> = None;
    let mut pending_open: Vec<TimedChar> = Vec::new();
    let mut pending_preposed: Option<TimedChar> = None;

    let flush = |words: &mut Vec<Word>,
                 text: &mut String,
                 start: &mut f64,
                 end: &mut f64,
                 script: &mut Option<Script>| {
        if !text.is_empty() {
            words.push(Word {
                text: std::mem::take(text),
                start: seconds_to_rational(*start),
                end: seconds_to_rational((*end).max(*start)),
            });
        }
        *start = 0.0;
        *end = 0.0;
        *script = None;
    };

    let start_word = |text: &mut String,
                      start: &mut f64,
                      end: &mut f64,
                      script: &mut Option<Script>,
                      pending_open: &mut Vec<TimedChar>,
                      pending_preposed: &mut Option<TimedChar>,
                      entry: TimedChar,
                      kind: Script| {
        let mut s = entry.start;
        let mut e = entry.end;
        for open in pending_open.drain(..) {
            text.push(open.ch);
            s = s.min(open.start);
            e = e.max(open.end);
        }
        if let Some(pre) = pending_preposed.take() {
            text.push(pre.ch);
            s = s.min(pre.start);
            e = e.max(pre.end);
        }
        text.push(entry.ch);
        *start = s;
        *end = e.max(s);
        *script = Some(kind);
    };

    let mut i = 0;
    while i < entries.len() {
        // Strip inline audio tags like `[whispers]` and treat them as boundaries.
        if let Some(after) = tag_end(&entries, i) {
            flush(
                &mut words,
                &mut current_text,
                &mut current_start,
                &mut current_end,
                &mut current_script,
            );
            flush_pending(&mut words, &mut pending_open, &mut pending_preposed);
            i = after;
            continue;
        }

        let entry = entries[i];
        let kind = classify(entry.ch, current_script);

        match kind {
            Script::Space => {
                flush(
                    &mut words,
                    &mut current_text,
                    &mut current_start,
                    &mut current_end,
                    &mut current_script,
                );
                flush_pending(&mut words, &mut pending_open, &mut pending_preposed);
            }
            Script::CjkOpen => {
                flush(
                    &mut words,
                    &mut current_text,
                    &mut current_start,
                    &mut current_end,
                    &mut current_script,
                );
                pending_open.push(entry);
            }
            Script::CjkClose => {
                if !current_text.is_empty() {
                    current_text.push(entry.ch);
                    current_start = current_start.min(entry.start);
                    current_end = current_end.max(entry.end);
                } else if let Some(last) = words.last_mut() {
                    last.text.push(entry.ch);
                    let end = seconds_to_rational(entry.end);
                    if end > last.end {
                        last.end = end;
                    }
                } else {
                    pending_open.push(entry);
                }
            }
            Script::Han => {
                flush(
                    &mut words,
                    &mut current_text,
                    &mut current_start,
                    &mut current_end,
                    &mut current_script,
                );
                start_word(
                    &mut current_text,
                    &mut current_start,
                    &mut current_end,
                    &mut current_script,
                    &mut pending_open,
                    &mut pending_preposed,
                    entry,
                    Script::Han,
                );
            }
            Script::Cluster => {
                if is_combining_mark(entry.ch) && !current_text.is_empty() {
                    current_text.push(entry.ch);
                    current_start = current_start.min(entry.start);
                    current_end = current_end.max(entry.end);
                } else if is_preposed_vowel(entry.ch) {
                    flush(
                        &mut words,
                        &mut current_text,
                        &mut current_start,
                        &mut current_end,
                        &mut current_script,
                    );
                    if let Some(prev) = pending_preposed.replace(entry) {
                        words.push(Word {
                            text: prev.ch.to_string(),
                            start: seconds_to_rational(prev.start),
                            end: seconds_to_rational(prev.end.max(prev.start)),
                        });
                    }
                } else {
                    flush(
                        &mut words,
                        &mut current_text,
                        &mut current_start,
                        &mut current_end,
                        &mut current_script,
                    );
                    start_word(
                        &mut current_text,
                        &mut current_start,
                        &mut current_end,
                        &mut current_script,
                        &mut pending_open,
                        &mut pending_preposed,
                        entry,
                        Script::Cluster,
                    );
                }
            }
            Script::Spaced | Script::Hiragana | Script::Katakana => {
                let same_run = current_script == Some(kind)
                    || (kind == Script::Spaced
                        && matches!(
                            current_script,
                            Some(
                                Script::Han | Script::Hiragana | Script::Katakana | Script::Cluster
                            )
                        )
                        && is_ascii_closing_punct(entry.ch));
                if same_run {
                    current_text.push(entry.ch);
                    current_start = current_start.min(entry.start);
                    current_end = current_end.max(entry.end);
                } else {
                    flush(
                        &mut words,
                        &mut current_text,
                        &mut current_start,
                        &mut current_end,
                        &mut current_script,
                    );
                    start_word(
                        &mut current_text,
                        &mut current_start,
                        &mut current_end,
                        &mut current_script,
                        &mut pending_open,
                        &mut pending_preposed,
                        entry,
                        kind,
                    );
                }
            }
        }
        i += 1;
    }

    flush(
        &mut words,
        &mut current_text,
        &mut current_start,
        &mut current_end,
        &mut current_script,
    );
    flush_pending(&mut words, &mut pending_open, &mut pending_preposed);
    words
}

fn flush_pending(
    words: &mut Vec<Word>,
    pending_open: &mut Vec<TimedChar>,
    pending_preposed: &mut Option<TimedChar>,
) {
    if let Some(pre) = pending_preposed.take() {
        pending_open.push(pre);
    }
    if pending_open.is_empty() {
        return;
    }
    let mut text = String::new();
    let mut start = f64::INFINITY;
    let mut end = 0.0_f64;
    for entry in pending_open.drain(..) {
        text.push(entry.ch);
        start = start.min(entry.start);
        end = end.max(entry.end);
    }
    if !start.is_finite() {
        start = 0.0;
    }
    words.push(Word {
        text,
        start: seconds_to_rational(start),
        end: seconds_to_rational(end.max(start)),
    });
}

fn flatten(alignment: &CharAlignment) -> Vec<TimedChar> {
    let count = alignment
        .characters
        .len()
        .min(alignment.character_start_times_seconds.len())
        .min(alignment.character_end_times_seconds.len());
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        let start = sanitize_secs(alignment.character_start_times_seconds[idx]);
        let end = sanitize_secs(alignment.character_end_times_seconds[idx]).max(start);
        for ch in alignment.characters[idx].chars() {
            out.push(TimedChar { ch, start, end });
        }
    }
    out
}

fn sanitize_secs(secs: f64) -> f64 {
    if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    }
}

fn seconds_to_rational(secs: f64) -> Rational {
    let ms = (sanitize_secs(secs) * 1000.0).round() as i64;
    Rational::new(ms, 1000).expect("1000 isn't zero")
}

/// If `entries[start]` begins an ElevenLabs inline audio tag `[...]` or SSML
/// `<break ...>` tag, returns the index immediately after its closing
/// delimiter.
fn tag_end(entries: &[TimedChar], start: usize) -> Option<usize> {
    match entries[start].ch {
        '[' => {
            let mut j = start + 1;
            while j < entries.len() {
                match entries[j].ch {
                    ']' if j > start + 1 => return Some(j + 1),
                    '[' | ']' | '\n' | '\r' => return None,
                    _ => j += 1,
                }
            }
            None
        }
        '<' => {
            let rest: String = entries[start..]
                .iter()
                .take(7)
                .map(|entry| entry.ch)
                .collect();
            if !rest.to_ascii_lowercase().starts_with("<break") {
                return None;
            }
            let after_name = entries.get(start + 6).map(|entry| entry.ch);
            if !matches!(after_name, Some(' ' | '\t' | '/' | '>')) {
                return None;
            }
            let mut j = start + 6;
            while j < entries.len() {
                match entries[j].ch {
                    '>' => return Some(j + 1),
                    '<' | '\n' | '\r' => return None,
                    _ => j += 1,
                }
            }
            None
        }
        _ => None,
    }
}

fn classify(ch: char, prev: Option<Script>) -> Script {
    if ch.is_whitespace() {
        return Script::Space;
    }
    if is_cjk_open(ch) {
        return Script::CjkOpen;
    }
    if is_cjk_close(ch) {
        return Script::CjkClose;
    }
    if ch == 'ー' {
        return match prev {
            Some(Script::Hiragana) => Script::Hiragana,
            _ => Script::Katakana,
        };
    }
    if is_han(ch) {
        return Script::Han;
    }
    if is_hiragana(ch) {
        return Script::Hiragana;
    }
    if is_katakana(ch) {
        return Script::Katakana;
    }
    if is_cluster_script(ch) {
        return Script::Cluster;
    }
    Script::Spaced
}

fn is_han(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
            | 0x3005 // 々 ideographic iteration mark
    )
}

fn is_hiragana(ch: char) -> bool {
    matches!(ch as u32, 0x3040..=0x309F)
}

fn is_katakana(ch: char) -> bool {
    matches!(ch as u32, 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF65..=0xFF9F)
}

fn is_cluster_script(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0E00..=0x0E7F // Thai
            | 0x0E80..=0x0EFF // Lao
            | 0x0F00..=0x0FFF // Tibetan
            | 0x1000..=0x109F // Myanmar
            | 0x1780..=0x17FF // Khmer
    )
}

fn is_preposed_vowel(ch: char) -> bool {
    matches!(ch as u32, 0x0E40..=0x0E44 | 0x0EC0..=0x0EC4)
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch as u32,
        // Thai vowels/tones/diacritics above and below
        0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        // Lao vowels/tones above and below
        | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD
        // Tibetan vowel signs and subjoined consonants
        | 0x0F18..=0x0F19 | 0x0F35 | 0x0F37 | 0x0F39 | 0x0F71..=0x0F84 | 0x0F86..=0x0F87 | 0x0F8D..=0x0FBC
        // Myanmar vowel signs, medials, virama, tones
        | 0x102B..=0x103E | 0x1056..=0x1059 | 0x105E..=0x1060 | 0x1062..=0x1064 | 0x1067..=0x106D | 0x1071..=0x1074 | 0x1082..=0x108D | 0x108F | 0x109A..=0x109D
        // Khmer dependent vowels, coeng, signs
        | 0x17B6..=0x17D3 | 0x17DD
    )
}

fn is_cjk_open(ch: char) -> bool {
    matches!(
        ch,
        '「' | '『' | '（' | '【' | '《' | '〈' | '〔' | '［' | '｛' | '“' | '‘'
    )
}

fn is_cjk_close(ch: char) -> bool {
    matches!(
        ch,
        '。' | '、'
            | '，'
            | '！'
            | '？'
            | '」'
            | '』'
            | '）'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '］'
            | '｝'
            | '；'
            | '：'
            | '・'
            | '”'
            | '’'
    )
}

fn is_ascii_closing_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn even(text: &str, step: f64) -> CharAlignment {
        let mut characters = Vec::new();
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        for (idx, ch) in text.chars().enumerate() {
            characters.push(ch.to_string());
            let start = idx as f64 * step;
            starts.push(start);
            ends.push(start + step);
        }
        CharAlignment {
            characters,
            character_start_times_seconds: starts,
            character_end_times_seconds: ends,
        }
    }

    fn ms(v: i64) -> Rational {
        Rational::new(v, 1000).unwrap()
    }

    #[test]
    fn english_words_keep_punctuation_and_exact_spans() {
        let words = to_words(&even("Hello, world! Don't stop.", 0.05));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Hello,", "world!", "Don't", "stop."]);
        assert_eq!((words[0].start, words[0].end), (ms(0), ms(300)));
        assert_eq!((words[1].start, words[1].end), (ms(350), ms(650)));
    }

    #[test]
    fn inline_audio_tags_and_break_tags_are_omitted_from_words() {
        let words = to_words(&even("[whispers] Hello [laughs] world!", 0.05));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Hello", "world!"]);
        // `[whispers] ` is 11 chars * 50ms = 550ms
        assert_eq!(words[0].start, ms(550));

        let joined = to_words(&even("Hi[sighs]there<break time=\"0.5s\" />now", 0.05));
        let texts: Vec<_> = joined.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Hi", "there", "now"]);

        let unmatched = to_words(&even("a [ b", 0.05));
        let texts: Vec<_> = unmatched.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["a", "[", "b"]);
    }

    #[test]
    fn chinese_breaks_each_ideograph_and_attaches_punctuation() {
        let words = to_words(&even("「你好」，世界！", 0.1));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["「你", "好」，", "世", "界！"]);
        assert_eq!((words[0].start, words[0].end), (ms(0), ms(200)));
        assert_eq!((words[3].start, words[3].end), (ms(600), ms(800)));
    }

    #[test]
    fn japanese_segments_at_script_boundaries() {
        let words = to_words(&even("私はコーヒーを飲みます。", 0.05));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["私", "は", "コーヒー", "を", "飲", "みます。"]);
    }

    #[test]
    fn thai_groups_combining_marks_and_preposed_vowels() {
        // ส วั ส ดี เ ล่ น
        let words = to_words(&even("สวัสดีเล่น", 0.05));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["ส", "วั", "ส", "ดี", "เล่", "น"]);
    }

    #[test]
    fn mixed_latin_and_cjk_splits_cleanly() {
        let words = to_words(&even("Hello世界!", 0.05));
        let texts: Vec<_> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Hello", "世", "界!"]);
    }

    #[test]
    fn tag_only_input_produces_no_words() {
        assert!(to_words(&even("[sighs]", 0.05)).is_empty());
        assert!(to_words(&CharAlignment::default()).is_empty());
    }
}
