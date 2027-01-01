//! What the adapters share of a virtual camera: the prompt that tells an
//! Endpoint of one in words.

use std::borrow::Cow;

use studio_core::{CameraForm, CameraPath, JobRequest, Millionths, Rational};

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

/// How the camera of `path` has moved and turned at each of `times` since the
/// first of them: 4x4 matrices, row by row, that take what it sees then to
/// how it saw things at first. Its axes are glTF's and Blender's: X to its
/// right, Y up, and it looks down −Z. Distances are in metres.
pub(crate) fn since_the_first(
    path: &CameraPath,
    times: impl IntoIterator<Item = Rational>,
) -> Vec<[[f64; 4]; 4]> {
    let mut first = None;
    let since = |time| {
        let camera = path.at(time);
        let first = *first.get_or_insert(camera);
        let [now, then] = [&camera, &first].map(|c| c.position.map(Millionths::value));
        let moved = [0, 1, 2].map(|i| now[i] - then[i]);
        let axes = camera.axes();
        let [right, up, back] = first.axes().map(|axis| {
            let along = |other: [f64; 3]| {
                let sum: f64 = axis.iter().zip(other).map(|(a, b)| a * b).sum();
                // As exact as a camera is, and without a negative zero.
                (sum * 1e6).round() / 1e6 + 0.0
            };
            [along(axes[0]), along(axes[1]), along(axes[2]), along(moved)]
        });
        [right, up, back, [0.0, 0.0, 0.0, 1.0]]
    };
    times.into_iter().map(since).collect()
}

#[cfg(test)]
mod tests {
    use studio_core::{CameraMove, EditRate, Format, MoveDirection};

    use super::*;

    fn video(moves: &[CameraMove]) -> JobRequest {
        JobRequest::TextToVideo {
            audio: None,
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

    /// By hand: whichever way it looks at first, it moves in its own
    /// directions, and a pan to the left is a turn about its own Y.
    #[test]
    fn a_camera_goes_from_where_it_was_first_in_its_own_axes() {
        let over = |direction, amount, start| CameraMove {
            direction,
            amount: Millionths::new(amount).unwrap(),
            start: Rational::whole(start),
            end: Rational::whole(start + 1),
        };
        let moves = [
            over(MoveDirection::PanRight, 90.0, 0),
            over(MoveDirection::TruckRight, 2.0, 1),
            over(MoveDirection::DollyIn, 3.0, 2),
            over(MoveDirection::PanLeft, 90.0, 3),
        ];
        let path = CameraPath::default().with_moves(&moves).unwrap();

        let since = since_the_first(&path, (1..=4).map(Rational::whole));

        let near = |found: [[f64; 4]; 4], expected: [[f64; 4]; 4]| {
            let pairs = found.iter().flatten().zip(expected.iter().flatten());
            assert!(
                pairs.clone().all(|(a, b)| (a - b).abs() < 1e-5),
                "{found:?}"
            );
        };
        let moved = |x, z| {
            [
                [1.0, 0.0, 0.0, x],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, z],
                [0.0, 0.0, 0.0, 1.0],
            ]
        };
        near(since[0], moved(0.0, 0.0));
        near(since[1], moved(2.0, 0.0));
        near(since[2], moved(2.0, -3.0));
        let [_, up, _, last] = moved(0.0, 0.0);
        // What was to its left is ahead of it now.
        near(
            since[3],
            [[0.0, 0.0, 1.0, 2.0], up, [-1.0, 0.0, 0.0, -3.0], last],
        );
    }
}
