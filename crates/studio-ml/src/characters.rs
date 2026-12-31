//! What the adapters share of a Character Lock: the line that tells an
//! Endpoint which of its reference images show whom.

use std::borrow::Cow;
use std::ops::Range;

use studio_core::{CharacterImages, JobRequest};

/// The user's `prompt` as it is, and before it a line that ties the name of
/// each Character of `request` to its images. `token` is what the Endpoint
/// calls the image at an index among those of all of them.
pub(crate) fn introduced<'a>(
    prompt: &'a str,
    request: &JobRequest,
    token: impl Fn(usize) -> String,
) -> Cow<'a, str> {
    introduced_by(prompt, request, |_, images| images.map(&token).collect())
}

/// [`introduced`] for an Endpoint that calls all images of a Character by one
/// name: `token`, of the Character's index.
pub(crate) fn introduced_whole<'a>(
    prompt: &'a str,
    request: &JobRequest,
    token: impl Fn(usize) -> String,
) -> Cow<'a, str> {
    introduced_by(prompt, request, |character, _| vec![token(character)])
}

/// [`introduced`], with `tokens` as what the Endpoint calls the Character at
/// an index, whose images are those at a range of all of them.
fn introduced_by<'a>(
    prompt: &'a str,
    request: &JobRequest,
    tokens: impl Fn(usize, Range<usize>) -> Vec<String>,
) -> Cow<'a, str> {
    let characters = request.characters();
    if characters.is_empty() {
        return Cow::Borrowed(prompt);
    }
    let mut next = 0;
    let mut introduce = |(index, character): (usize, &CharacterImages)| {
        let images = next..next + character.images.len();
        next = images.end;
        let tokens = tokens(index, images);
        let shows = if tokens.len() == 1 { "shows" } else { "show" };
        format!("{} {shows} {}.", in_a_row(&tokens), character.name)
    };
    let line: Vec<String> = characters.iter().enumerate().map(&mut introduce).collect();
    let line = line.join(" ");
    Cow::Owned(match prompt.is_empty() {
        true => line,
        false => format!("{line}\n{prompt}"),
    })
}

/// "A", "A and B" or "A, B and C".
fn in_a_row(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [others @ .., last] => format!("{} and {last}", others.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{BlobHash, Format, ImageSpec, MediaRef, MediaSpec};

    use super::*;

    fn showing(characters: &[(&str, usize)]) -> JobRequest {
        let image = |index: usize| MediaRef {
            blob: BlobHash::of(&[index as u8]),
            spec: MediaSpec::Image(ImageSpec {
                width: 8,
                height: 8,
                codec: "png".to_owned(),
            }),
        };
        let shown = |&(name, images): &(&str, usize)| CharacterImages {
            name: name.to_owned(),
            images: (0..images).map(image).collect(),
        };
        JobRequest::TextToImage {
            controls: Vec::new(),
            prompt: String::new(),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            characters: characters.iter().map(shown).collect(),
            seed: 0,
        }
    }

    #[test]
    fn one_line_before_the_prompt_ties_each_name_to_its_images() {
        let token = |index: usize| format!("Image {}", index + 1);
        let request = showing(&[("Ana", 3), ("Bo the dog", 1), ("Cy", 2)]);
        let prompt = " Ana greets Bo the dog.\nCy waves.";

        assert_eq!(
            introduced(prompt, &request, token),
            "Image 1, Image 2 and Image 3 show Ana. Image 4 shows Bo the dog. \
             Image 5 and Image 6 show Cy.\n Ana greets Bo the dog.\nCy waves."
        );
        assert_eq!(introduced(prompt, &showing(&[]), token), prompt);
        let whole = introduced_whole(prompt, &request, |index| format!("@Element{}", index + 1));
        assert_eq!(
            whole,
            "@Element1 shows Ana. @Element2 shows Bo the dog. @Element3 shows Cy.\n Ana greets \
             Bo the dog.\nCy waves."
        );
        let alone = introduced("", &showing(&[("Ana", 1)]), token);
        assert_eq!(alone, "Image 1 shows Ana.");
    }
}
