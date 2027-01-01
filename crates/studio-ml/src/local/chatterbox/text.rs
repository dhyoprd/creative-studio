//! A text as Chatterbox is given it: cut into what it says in one go, and
//! written as it learnt to read.

use icu_segmenter::SentenceSegmenter;
use icu_segmenter::options::SentenceBreakInvariantOptions;

/// The most characters it is given at once. That is some twenty seconds of
/// speech: half of what it can say in one go, as some say less in a second.
const LONGEST: usize = 300;
/// The fewest. It learnt from sentences, and of a word alone it makes
/// something else as often as not, so a shorter one goes with its neighbour.
const SHORTEST: usize = 20;

/// What ends in a full stop and goes on.
const SHORT_FOR: [&str; 12] = [
    "Mr.", "Mrs.", "Ms.", "Dr.", "Prof.", "St.", "Sr.", "Jr.", "vs.", "e.g.", "i.e.", "No.",
];

/// What is said in one go each: the sentences of `text`, the shortest joined
/// and the longest cut where that is heard the least. None for a text without
/// a word in it.
pub(in crate::local) fn pieces(text: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    for sentence in sentences(text) {
        let short = |piece: &String| length(piece) < SHORTEST;
        match pieces.last_mut() {
            Some(last) if short(last) || short(&sentence) => {
                last.push(' ');
                last.push_str(&sentence);
            }
            _ => pieces.push(sentence),
        }
    }
    let pieces = pieces.iter().flat_map(|piece| cut(piece));
    pieces.map(|piece| cleaned(&piece)).collect()
}

fn length(text: &str) -> usize {
    text.chars().count()
}

/// The sentences of `text`, without what only lays it out.
fn sentences(text: &str) -> Vec<String> {
    let breaks = SentenceSegmenter::new(SentenceBreakInvariantOptions::default());
    let breaks: Vec<usize> = breaks.segment_str(text).collect();
    let mut sentences: Vec<String> = Vec::new();
    let mut goes_on = false;
    for ends in breaks.windows(2) {
        let words: Vec<&str> = text[ends[0]..ends[1]].split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let sentence = words.join(" ");
        match sentences.last_mut() {
            Some(last) if goes_on => {
                last.push(' ');
                last.push_str(&sentence);
            }
            _ => sentences.push(sentence),
        }
        goes_on = words.last().is_some_and(|last| SHORT_FOR.contains(last));
    }
    sentences
}

/// `sentence` in pieces that aren't too long: cut after the last clause that
/// fits, or else after the last word, or else anywhere.
fn cut(sentence: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = sentence;
    while length(rest) > LONGEST {
        let fits = rest
            .char_indices()
            .nth(LONGEST)
            .map_or(rest.len(), |(at, _)| at);
        let fits = &rest[..fits];
        // Not so early that what is left over is a word.
        let late = |at: &usize| length(&fits[..*at]) >= LONGEST / 3;
        let clause = fits.rmatch_indices([',', ';', ':', '—', '–']);
        let clause = clause.map(|(at, mark)| at + mark.len()).find(late);
        let word = || fits.rfind(' ').filter(late);
        let at = clause.or_else(word).unwrap_or(fits.len());
        pieces.push(rest[..at].trim().to_owned());
        rest = rest[at..].trim_start();
    }
    pieces.push(rest.to_owned());
    pieces
}

/// A piece of a text with the marks it learnt, as the publisher's `punc_norm`
/// writes them:
/// <https://github.com/resemble-ai/chatterbox/blob/cc812d31d4a9b05452a1b906b086f5417a4cbd4a/src/chatterbox/tts_turbo.py#L30>.
fn cleaned(piece: &str) -> String {
    let mut piece = piece.to_owned();
    for (mark, known) in [
        ("…", ", "),
        (":", ","),
        ("—", "-"),
        ("–", "-"),
        (" ,", ","),
        ("“", "\""),
        ("”", "\""),
        ("‘", "'"),
        ("’", "'"),
    ] {
        piece = piece.replace(mark, known);
    }
    let mut piece = piece.trim_end().to_owned();
    if !piece.ends_with(['.', '!', '?', '-', ',']) {
        piece.push('.');
    }
    let mut letters = piece.chars();
    match letters.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().chain(letters).collect(),
        _ => piece,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_said_sentence_by_sentence() {
        let text = "The tide was already turning. Nobody on the quay had noticed it yet!\n\n\
                    Was that the bell, or the wind again?  \"It is the bell,\" said the keeper.";
        assert_eq!(
            pieces(text),
            [
                "The tide was already turning.",
                "Nobody on the quay had noticed it yet!",
                "Was that the bell, or the wind again?",
                "\"It is the bell,\" said the keeper.",
            ]
        );
    }

    #[test]
    fn what_is_short_goes_with_its_neighbour() {
        assert_eq!(pieces("Stop."), ["Stop."]);
        assert_eq!(
            pieces("No. Stop! I said that you have to stop right there. Now."),
            ["No. Stop! I said that you have to stop right there. Now."]
        );
    }

    #[test]
    fn a_full_stop_that_ends_no_sentence_is_read_over() {
        let text = "Yesterday morning I went to see Dr. Ada Marsh about the lighthouse.";
        assert_eq!(pieces(text), [text]);
    }

    #[test]
    fn a_sentence_that_is_too_long_is_cut_where_it_pauses() {
        let clause = "and the boats came in one after another from the north";
        let sentence = format!("The day wore on, {}.", [clause; 12].join(", "));

        let cut = pieces(&sentence);

        assert!(cut.len() > 1);
        for piece in &cut {
            assert!(length(piece) <= LONGEST, "{piece}");
            assert!(
                piece.ends_with(clause) || piece.ends_with([',', '.']),
                "{piece}"
            );
        }
        let all = cut.join(" ").to_lowercase();
        assert_eq!(all, sentence.to_lowercase(), "nothing is left out");

        // Without a pause, between words, and without words, anywhere.
        let words = pieces(&["tide"; 100].join(" "));
        assert!(words.iter().all(|piece| length(piece) <= LONGEST + 1));
        assert!(words.iter().all(|piece| {
            piece
                .to_lowercase()
                .split(' ')
                .all(|word| word.trim_end_matches('.') == "tide")
        }));
        let ö = "ö".repeat(700);
        assert_eq!(pieces(&ö).len(), 3);
    }

    #[test]
    fn it_is_written_as_the_model_learnt_to_read() {
        assert_eq!(
            pieces("she said: “wait…  here” — and he didn’t"),
            ["She said, \"wait,  here\" - and he didn't."]
        );
        assert_eq!(pieces(" \n\t "), Vec::<String>::new());
    }
}
