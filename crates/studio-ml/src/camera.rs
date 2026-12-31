//! What the adapters share of a virtual camera: the prompt that tells an
//! Endpoint of one in words.

use std::borrow::Cow;

use studio_core::{CameraForm, CameraPath, JobRequest, Rational};

/// The camera of `request` and how long the clip is, if it is a video with
/// one.
pub(crate) fn of(request: &JobRequest) -> Option<(&CameraPath, Rational)> {
    match request {
        JobRequest::TextToVideo {
            camera, duration, ..
        }
        | JobRequest::ImageToVideo {
            camera, duration, ..
        } => Some((camera.as_ref()?, *duration)),
        _ => None,
    }
}

/// The user's `prompt` as it is, and after it a sentence for each Camera Move
/// of `request`, in order. For an Endpoint that takes the camera in words.
pub(crate) fn in_words<'a>(prompt: &'a str, request: &JobRequest) -> Cow<'a, str> {
    let told = of(request).map(|(path, duration)| CameraForm::Words.told(path, duration));
    let sentences: Vec<String> = told.iter().flatten().map(ToString::to_string).collect();
    if sentences.is_empty() {
        return Cow::Borrowed(prompt);
    }
    let sentences = sentences.join(" ");
    Cow::Owned(match prompt.is_empty() {
        true => sentences,
        false => format!("{prompt}\n\n{sentences}"),
    })
}

#[cfg(test)]
mod tests {
    use studio_core::{CameraMove, EditRate, Format, Millionths, MoveDirection};

    use super::*;

    fn video(moves: &[CameraMove]) -> JobRequest {
        JobRequest::TextToVideo {
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: String::new(),
            duration: Rational::whole(4),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: Some(CameraPath::default().with_moves(moves).unwrap()),
            seed: 0,
        }
    }

    #[test]
    fn the_moves_come_after_the_prompt_in_order_and_leave_it_as_it_is() {
        let go = |direction, amount, start| CameraMove {
            direction,
            amount: Millionths::new(amount).unwrap(),
            start: Rational::whole(start),
            end: Rational::whole(start + 2),
        };
        let moves = [
            go(MoveDirection::DollyIn, 1.5, 0),
            go(MoveDirection::PanLeft, 30.0, 2),
        ];
        let prompt = " A lighthouse, at dusk";

        assert_eq!(
            in_words(prompt, &video(&moves)),
            " A lighthouse, at dusk\n\n\
             The camera moves forward by 1.5 m, from second 0 to second 2. \
             The camera pans left by 30 degrees, from second 2 to second 4."
        );
        assert_eq!(in_words(prompt, &video(&[])), prompt, "a still camera");
        assert!(in_words("", &video(&moves)).starts_with("The camera moves"));
    }
}
