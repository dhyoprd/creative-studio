//! A text cut into what a Chatterbox Model says in one go.

use icu_segmenter::SentenceSegmenter;
use icu_segmenter::options::SentenceBreakInvariantOptions;

/// The most letters it is given at once. That is some twenty seconds of
/// speech: half of what it can say in one go, as some say less in a second.
const LONGEST: usize = 300;
/// The fewest. It learnt from sentences, and of a word alone it makes
/// something else as often as not, so a shorter one goes with its neighbour.
const SHORTEST: usize = 20;

/// What ends in a full stop and goes on, often with a capital or a number, in
/// the languages that the Models speak.
const SHORT_FOR: [&str; 47] = [
    "Mr.", "Mrs.", "Ms.", "Dr.", "Prof.", "St.", "Sr.", "Jr.", "vs.", "e.g.", "i.e.", "No.", "Hr.",
    "Fr.", "hr.", "fr.", "dr.", "prof.", "Nr.", "nr.", "ca.", "bzw.", "Sra.", "Srta.", "Dra.",
    "Sig.", "Dott.", "Dhr.", "Mevr.", "dhr.", "mevr.", "bijv.", "kl.", "f.eks.", "t.ex.", "esim.",
    "np.", "ul.", "św.", "г.", "ул.", "им.", "κ.", "κα.", "Sn.", "Bw.", "Bi.",
];
/// What a clause ends with.
const PAUSES: [char; 7] = [',', ';', ':', '—', '–', '،', '؛'];

/// `piece` with each of the `marks` written as the one beside it, in this order,
/// and a full stop if it ends with none of `ends`.
pub(super) fn punctuated(piece: &str, marks: &[(&str, &str)], ends: &[char]) -> String {
    let as_known = |piece: String, (mark, known): &(&str, &str)| piece.replace(mark, known);
    let piece = marks.iter().fold(piece.to_owned(), as_known);
    let mut piece = piece.trim_end().to_owned();
    if !piece.ends_with(ends) {
        piece.push('.');
    }
    piece
}

/// What is said in one go each: the sentences of `text`, the shortest joined
/// and the longest cut where that is heard the least. None for a text without
/// a letter or a digit in it.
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
    if !text.contains(char::is_alphanumeric) {
        return Vec::new();
    }
    pieces.iter().flat_map(|piece| cut(piece)).collect()
}

/// Two pieces that say what `piece` does, if it is long enough for two.
pub(in crate::local) fn halves(piece: &str) -> Option<[String; 2]> {
    let all = length(piece);
    (all >= 2 * SHORTEST).then(|| {
        let (first, second) = cut_between(piece, all / 3, all * 2 / 3);
        [first, second].map(str::to_owned)
    })
}

/// About how long `text` takes to say, in letters.
pub(in crate::local) fn length(text: &str) -> usize {
    text.chars().map(letters).sum()
}

/// How many letters `character` is. A Korean one is a syllable of two or three.
fn letters(character: char) -> usize {
    match character {
        '\u{ac00}'..='\u{d7a3}' => 3,
        _ => 1,
    }
}

/// The sentences of `text`, without what only lays it out.
fn sentences(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    // An end of a line is no more than a space, and only an empty one ends a
    // sentence.
    let paragraphs = lines.split(|line| line.is_empty());
    paragraphs
        .flat_map(|lines| of_paragraph(&lines.join(" ")))
        .collect()
}

fn of_paragraph(text: &str) -> Vec<String> {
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
        goes_on = words.last().is_some_and(|last| is_short_for(last));
    }
    sentences
}

/// Whether the full stop of `word` says that it is cut short, as in a title or
/// an initial, or that it is one of a row, as in "3. Oktober". A sentence that
/// does end with such a number is said in one go with the next.
fn is_short_for(word: &str) -> bool {
    let Some(short) = word.strip_suffix('.') else {
        return false;
    };
    let mut letters = short.chars();
    let initial = letters.next().is_some_and(char::is_uppercase) && letters.as_str().is_empty();
    let day = (1..=2).contains(&short.len()) && short.bytes().all(|byte| byte.is_ascii_digit());
    initial || day || SHORT_FOR.contains(&word)
}

/// `sentence` in pieces that aren't too long, and not too short either.
fn cut(sentence: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = sentence;
    while length(rest) > LONGEST {
        let most = LONGEST.min(length(rest) - SHORTEST);
        let (first, others) = cut_between(rest, LONGEST / 3, most);
        pieces.push(first.to_owned());
        rest = others;
    }
    pieces.push(rest.to_owned());
    pieces
}

/// `text` in two, of which the first has from `least` to `most` letters: cut
/// after the last clause that ends there, or else after the last word, or else
/// at the last of them.
fn cut_between(text: &str, least: usize, most: usize) -> (&str, &str) {
    // Where there are `count` letters before, or one syllable fewer.
    let to = |count| {
        let mut before = 0;
        let mut characters = text.char_indices();
        let over = characters.find(|(_, character)| {
            before += letters(*character);
            before > count
        });
        over.map_or(text.len(), |(at, _)| at)
    };
    let (from, fits) = (to(least), &text[..to(most)]);
    let late = |at: &usize| *at >= from;
    let clause = fits.rmatch_indices(PAUSES);
    let clause = clause.map(|(at, mark)| at + mark.len()).find(late);
    let word = || fits.rfind(' ').filter(late);
    let (first, second) = text.split_at(clause.or_else(word).unwrap_or(fits.len()));
    (first.trim(), second.trim())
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
        for text in [
            "Yesterday morning I went to see Dr. Ada Marsh about the lighthouse.",
            "The book about it was written by J. K. Marsh, and it sold well.",
            "Die Insel war bis zum 3. Oktober für alle Besucher gesperrt.",
            "Ayer por la tarde fui a ver a la Sra. López para hablar del faro.",
            "Вчера вечером мы говорили о маяке на ул. Морской весь вечер.",
        ] {
            assert_eq!(pieces(text), [text]);
        }
    }

    #[test]
    fn a_year_ends_a_sentence() {
        let text = "Nobody has lit the lamp since 1984. The keeper left that winter.";
        assert_eq!(pieces(text).len(), 2);
    }

    #[test]
    fn an_arabic_comma_is_a_pause() {
        let clause = "ووصلت القوارب واحدا بعد الآخر من الشمال";
        for piece in pieces(&[clause; 12].join("، ")) {
            assert!(length(&piece) <= LONGEST);
            assert!(piece.trim_end_matches('،').ends_with(clause), "{piece}");
        }
    }

    #[test]
    fn the_end_of_a_line_ends_no_sentence() {
        assert_eq!(
            pieces(
                "The lamp was turning when the\r\nkeeper came down\r\n\r\nNobody saw him go out"
            ),
            [
                "The lamp was turning when the keeper came down",
                "Nobody saw him go out",
            ]
        );
    }

    #[test]
    fn what_is_left_of_a_long_sentence_is_never_a_word() {
        let sentences = [
            ["tide"; 61].join(" "),
            format!("{}, sir.", ["tide"; 60].join(" ")),
            format!("No. {}.", "a".repeat(LONGEST - 2)),
        ];
        for sentence in sentences {
            assert!(length(&sentence) > LONGEST);
            let pieces = pieces(&sentence);
            assert_eq!(pieces.len(), 2);
            assert!(
                pieces.iter().all(|piece| length(piece) >= SHORTEST),
                "{pieces:?}"
            );
        }
    }

    #[test]
    fn what_is_too_much_for_one_go_is_halved_in_the_middle() {
        let halves = |piece: &str| super::halves(piece).map(|[a, b]| format!("{a}|{b}"));
        assert_eq!(
            halves("Call me on 555 0142 0199, or else on 555 0177 0123 after six.").unwrap(),
            "Call me on 555 0142 0199,|or else on 555 0177 0123 after six."
        );
        assert_eq!(
            halves("Nobody has lit the lamp of this house for years.").unwrap(),
            "Nobody has lit the lamp of this|house for years."
        );
        assert_eq!(halves("Nobody has lit the lamp."), None);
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
    fn a_korean_syllable_is_as_long_as_its_letters() {
        assert_eq!(length("등대 a"), 8);
        let all = pieces(&["등대"; 60].join(" "));
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|piece| length(piece) <= LONGEST), "{all:?}");
    }

    #[test]
    fn nothing_is_said_of_what_has_no_letter() {
        for nothing in [" \n\t ", "", "…", "?! - ..."] {
            assert_eq!(pieces(nothing), Vec::<String>::new());
        }
    }
}
