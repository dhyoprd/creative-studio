//! Text from outside, such as what a Provider said of a Job. It is shown as
//! plain text, never as markup or links, and never at any length.

/// How much of a message a list shows, in characters.
pub(crate) const BRIEF: usize = 200;
/// How much of it is shown where the user asked for all of it.
pub(crate) const FULL: usize = 2_000;

/// `text` in one paragraph of at most `most` characters, and an ellipsis if
/// there was more. Whatever would break the line, reorder what is around it
/// or be there unseen is left out.
pub(crate) fn excerpt(text: &str, most: usize) -> String {
    let mut out = String::new();
    let mut length = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = length > 0;
            continue;
        }
        if is_unseen(c) {
            continue;
        }
        if length + usize::from(space) >= most {
            out.push('…');
            break;
        }
        if std::mem::take(&mut space) {
            out.push(' ');
            length += 1;
        }
        out.push(c);
        length += 1;
    }
    out
}

/// Whether `c` has no shape of its own: marks of direction, which can make a
/// text read as another one, and spaces of no width.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_message_stays_as_it_is() {
        assert_eq!(
            excerpt("503: try <b>later</b>", BRIEF),
            "503: try <b>later</b>"
        );
        assert_eq!(excerpt("", BRIEF), "");
    }

    #[test]
    fn a_long_message_is_cut_by_characters_and_says_so() {
        assert_eq!(excerpt("ééééé", 5), "ééééé");
        assert_eq!(excerpt("éééééé", 5), "ééééé…");
        assert_eq!(excerpt(&"word ".repeat(1_000), BRIEF).chars().count(), 200);
        assert_eq!(excerpt("ab cd", 2), "ab…");
    }

    #[test]
    fn a_message_is_one_paragraph_with_nothing_hidden_in_it() {
        assert_eq!(excerpt("\n a\r\n\tb\0c \n", BRIEF), "a b c");
        assert_eq!(excerpt("not \u{202E}delb\u{200B}", BRIEF), "not delb");
    }
}
