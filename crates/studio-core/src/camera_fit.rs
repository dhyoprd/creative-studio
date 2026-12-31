//! Fitting a virtual camera to an Endpoint: the form the Endpoint takes it
//! in, and what is lost on the way.
//!
//! It is a pure function of the Camera Path, the length of the clip and the
//! form, so that Routing can compare Endpoints and compile can say what the
//! chosen one leaves out before anything is paid for. An adapter asks the same
//! functions for what it sends, so the two can't disagree.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera::{Camera, CameraKey, CameraPath, Millionths};
use crate::camera_moves::{CameraMove, MoveDirection};
use crate::fitting::seconds as in_seconds;
use crate::time::Rational;

/// The form in which an Endpoint takes a camera. Its adapter turns a Camera
/// Path into that.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum CameraForm {
    /// It follows the Camera Path itself.
    Path {
        /// Whether it follows the lens too, and not only where the camera
        /// stands and looks.
        lens: bool,
    },
    /// It knows some Camera Moves by name.
    Moves {
        named: Vec<MoveDirection>,
        /// Whether one clip may have several.
        several: bool,
    },
    /// It reads of the camera in the prompt, and in no other way.
    #[default]
    Words,
}

impl CameraForm {
    pub(crate) fn is_words(&self) -> bool {
        *self == CameraForm::Words
    }

    /// Lower for a form that follows the camera more closely.
    pub(crate) fn rank(&self) -> u8 {
        match self {
            CameraForm::Path { .. } => 0,
            CameraForm::Moves { .. } => 1,
            CameraForm::Words => 2,
        }
    }

    /// The Camera Moves an Endpoint of this form is told of in a clip of
    /// `duration` seconds, in order. One that follows the path itself is told
    /// of none.
    pub fn told(&self, path: &CameraPath, duration: Rational) -> Vec<CameraMove> {
        let mut moves = path.until(duration).moves();
        match self {
            CameraForm::Path { .. } => moves.clear(),
            CameraForm::Moves { named, several } => {
                moves.retain(|each| named.contains(&each.direction));
                if !several {
                    moves.truncate(1);
                }
            }
            CameraForm::Words => {}
        }
        moves
    }

    /// What an Endpoint of this form loses of `camera` in a clip of `duration`
    /// seconds, each once.
    pub(crate) fn losses(&self, camera: &CameraWish, duration: Rational) -> Vec<CameraLoss> {
        let seen = camera.path.until(duration);
        let moves = seen.moves();
        let changes = |of: fn(&Camera) -> Lens| {
            let keys = seen.keys();
            keys.iter()
                .any(|key| of(&key.camera) != of(&keys[0].camera))
        };
        let mut losses = Vec::new();
        match self {
            CameraForm::Path { lens } => {
                if !lens && changes(Lens::of) {
                    losses.push(CameraLoss::LensChange);
                }
            }
            CameraForm::Moves { named, several } => {
                let mut told = 0;
                for &CameraMove { direction, .. } in &moves {
                    if !named.contains(&direction) {
                        losses.push(CameraLoss::UnnamedMove { direction });
                    } else if told > 0 && !several {
                        losses.push(CameraLoss::FurtherMove { direction });
                    } else {
                        told += 1;
                    }
                }
            }
            CameraForm::Words => {}
        }
        if !matches!(self, CameraForm::Path { .. }) {
            // A zoom is a Move, but nothing says the rest of the lens.
            if changes(Lens::besides_zoom) {
                losses.push(CameraLoss::LensChange);
            }
            if !moves.is_empty() {
                losses.push(CameraLoss::AmountsAndTiming);
            }
        }
        if !camera.opens_on_an_image {
            losses.push(CameraLoss::OpeningFraming);
        }
        if camera.path.changes_after(duration) {
            losses.push(CameraLoss::AfterTheEnd { end: duration });
        }
        let mut each = Vec::new();
        for loss in losses {
            if !each.contains(&loss) {
                each.push(loss);
            }
        }
        each
    }
}

impl fmt::Display for CameraForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CameraForm::Path { lens: true } => "the camera's path and lens",
            CameraForm::Path { lens: false } => "the camera's path",
            CameraForm::Moves { .. } => "Camera Moves by name",
            CameraForm::Words => "the camera in words",
        })
    }
}

/// What a camera sees through, to compare.
#[derive(PartialEq)]
struct Lens {
    focal_length: Option<Millionths>,
    others: (crate::camera::Sensor, Option<Millionths>, Millionths),
}

impl Lens {
    fn of(camera: &Camera) -> Lens {
        Lens {
            focal_length: Some(camera.focal_length),
            ..Lens::besides_zoom(camera)
        }
    }

    fn besides_zoom(camera: &Camera) -> Lens {
        Lens {
            focal_length: None,
            others: (camera.sensor, camera.f_stop, camera.focus_distance),
        }
    }
}

impl CameraPath {
    /// The path as far as a clip that ends at `end` shows it. It has a key
    /// there if it goes on.
    pub fn until(&self, end: Rational) -> CameraPath {
        let mut keys: Vec<CameraKey> = self.keys().to_vec();
        keys.retain(|key| key.time <= end);
        let goes_on = keys.len() < self.keys().len();
        if goes_on && keys.last().is_none_or(|last| last.time < end) {
            keys.push(CameraKey {
                // A camera is at its first key from the start.
                time: end.max(Rational::ZERO),
                camera: self.at(end),
            });
        }
        CameraPath::new(keys).expect("fewer keys of a path, in order, are one")
    }

    /// Whether the camera changes after `end`.
    fn changes_after(&self, end: Rational) -> bool {
        let there = self.at(end);
        let mut after = self.keys().iter().filter(|key| key.time > end);
        after.any(|key| key.camera != there)
    }
}

/// How much of a camera a Node insists on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CameraFit {
    /// Routing prefers the Endpoint that follows it best, and compile says
    /// what is lost.
    #[default]
    Any,
    /// An Endpoint that would lose any of its motion or lens change is ruled
    /// out.
    Exact,
}

impl CameraFit {
    /// Each of them, the default first.
    pub const ALL: [CameraFit; 2] = [CameraFit::Any, CameraFit::Exact];
}

impl fmt::Display for CameraFit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CameraFit::Any => "any",
            CameraFit::Exact => "exact",
        })
    }
}

/// The camera a Node asks of whichever Endpoint takes its Job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraWish {
    pub path: CameraPath,
    pub fit: CameraFit,
    /// Whether the clip starts on an image, which shows what the camera sees
    /// first.
    pub opens_on_an_image: bool,
}

/// What an Endpoint makes nothing of, of the camera wired into its Node.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error, Serialize, Deserialize, JsonSchema,
)]
#[serde(tag = "loss", rename_all = "snake_case")]
pub enum CameraLoss {
    /// It takes only where the camera stands and looks, or doesn't take all
    /// of the lens, which changes.
    #[error("how the lens changes")]
    LensChange,
    /// A Move it has no name for.
    #[error("the {direction}, which it has no name for")]
    UnnamedMove { direction: MoveDirection },
    /// A Move after the only one it takes in a clip.
    #[error("the {direction}, as it takes one Move in a video")]
    FurtherMove { direction: MoveDirection },
    /// How far, how fast and when exactly the camera moves.
    #[error("exact amounts and timing")]
    AmountsAndTiming,
    /// What the camera sees first. Nothing shows it, as there is no first
    /// image.
    #[error("the opening framing, as there is no first image")]
    OpeningFraming,
    /// What the camera does after the clip ends, at `end` seconds.
    #[error("what comes after the video ends, at {}", in_seconds(*end))]
    AfterTheEnd { end: Rational },
}

impl CameraLoss {
    /// Whether it is of the camera's motion or lens, on which a Node can
    /// insist, and not only of where it starts.
    pub fn is_of_motion(&self) -> bool {
        match self {
            CameraLoss::LensChange
            | CameraLoss::UnnamedMove { .. }
            | CameraLoss::FurtherMove { .. }
            | CameraLoss::AmountsAndTiming
            | CameraLoss::AfterTheEnd { .. } => true,
            CameraLoss::OpeningFraming => false,
        }
    }
}

/// `losses` in words, one after another.
pub(crate) fn all_lost(losses: &[CameraLoss]) -> String {
    let words: Vec<String> = losses.iter().map(ToString::to_string).collect();
    words.join("; ")
}

impl fmt::Display for MoveDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MoveDirection::PanLeft => "pan left",
            MoveDirection::PanRight => "pan right",
            MoveDirection::TiltUp => "tilt up",
            MoveDirection::TiltDown => "tilt down",
            MoveDirection::RollClockwise => "clockwise roll",
            MoveDirection::RollCounterclockwise => "counterclockwise roll",
            MoveDirection::DollyIn => "dolly in",
            MoveDirection::DollyOut => "dolly out",
            MoveDirection::TruckLeft => "truck left",
            MoveDirection::TruckRight => "truck right",
            MoveDirection::PedestalUp => "pedestal up",
            MoveDirection::PedestalDown => "pedestal down",
            MoveDirection::ZoomIn => "zoom in",
            MoveDirection::ZoomOut => "zoom out",
        })
    }
}

/// One plain sentence, as an Endpoint that takes the camera in words gets it.
impl fmt::Display for CameraMove {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let amount = in_hundredths(self.amount.value());
        match self.direction {
            MoveDirection::PanLeft => write!(f, "The camera pans left by {amount} degrees"),
            MoveDirection::PanRight => write!(f, "The camera pans right by {amount} degrees"),
            MoveDirection::TiltUp => write!(f, "The camera tilts up by {amount} degrees"),
            MoveDirection::TiltDown => write!(f, "The camera tilts down by {amount} degrees"),
            MoveDirection::RollClockwise => {
                write!(f, "The camera rolls clockwise by {amount} degrees")
            }
            MoveDirection::RollCounterclockwise => {
                write!(f, "The camera rolls counterclockwise by {amount} degrees")
            }
            MoveDirection::DollyIn => write!(f, "The camera moves forward by {amount} m"),
            MoveDirection::DollyOut => write!(f, "The camera moves back by {amount} m"),
            MoveDirection::TruckLeft => write!(f, "The camera moves to the left by {amount} m"),
            MoveDirection::TruckRight => write!(f, "The camera moves to the right by {amount} m"),
            MoveDirection::PedestalUp => write!(f, "The camera rises by {amount} m"),
            MoveDirection::PedestalDown => write!(f, "The camera sinks by {amount} m"),
            MoveDirection::ZoomIn => write!(f, "The camera zooms in {amount} times"),
            MoveDirection::ZoomOut => write!(f, "The camera zooms out {amount} times"),
        }?;
        let at = |time: Rational| in_hundredths(time.num() as f64 / f64::from(time.den()));
        write!(
            f,
            ", from second {} to second {}.",
            at(self.start),
            at(self.end)
        )
    }
}

/// `value` to two places, without zeros at the end.
fn in_hundredths(value: f64) -> String {
    let written = format!("{value:.2}");
    written
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use MoveDirection::{DollyIn, PanLeft, TiltUp, ZoomIn};

    /// A Move by `amount` between two times, in seconds.
    fn go(direction: MoveDirection, amount: f64, start: i64, end: i64) -> CameraMove {
        CameraMove {
            direction,
            amount: Millionths::new(amount).unwrap(),
            start: Rational::whole(start),
            end: Rational::whole(end),
        }
    }

    fn lost(form: &CameraForm, moves: &[CameraMove], opens_on_an_image: bool) -> Vec<CameraLoss> {
        let wish = CameraWish {
            path: CameraPath::default().with_moves(moves).unwrap(),
            fit: CameraFit::Any,
            opens_on_an_image,
        };
        form.losses(&wish, Rational::whole(4))
    }

    const FOLLOWS: CameraForm = CameraForm::Path { lens: true };
    const POSES: CameraForm = CameraForm::Path { lens: false };

    fn named(named: &[MoveDirection], several: bool) -> CameraForm {
        let named = named.to_vec();
        CameraForm::Moves { named, several }
    }

    #[test]
    fn a_path_endpoint_loses_nothing_but_a_lens_change_it_does_not_take() {
        let (dolly, zoom) = (go(DollyIn, 2.0, 0, 4), go(ZoomIn, 1.5, 0, 4));

        assert_eq!(lost(&FOLLOWS, &[dolly, zoom], true), []);
        assert_eq!(lost(&POSES, &[dolly], true), []);
        assert_eq!(lost(&POSES, &[dolly, zoom], true), [CameraLoss::LensChange]);
    }

    #[test]
    fn an_endpoint_that_knows_moves_by_name_loses_the_others_and_all_after_its_only_one() {
        let moves = [
            go(DollyIn, 2.0, 0, 1),
            go(TiltUp, 10.0, 1, 2),
            go(PanLeft, 30.0, 2, 3),
        ];
        let tilt = CameraLoss::UnnamedMove { direction: TiltUp };
        let pan = CameraLoss::FurtherMove { direction: PanLeft };
        let known = [DollyIn, PanLeft];

        let one = named(&known, false);
        let several = named(&known, true);

        let inexact = CameraLoss::AmountsAndTiming;
        assert_eq!(lost(&one, &moves, true), [tilt, pan, inexact]);
        assert_eq!(lost(&several, &moves, true), [tilt, inexact]);
        let path = CameraPath::default().with_moves(&moves).unwrap();
        let told = |form: &CameraForm| -> Vec<MoveDirection> {
            let told = form.told(&path, Rational::whole(4));
            told.iter().map(|each| each.direction).collect()
        };
        assert_eq!(told(&one), [DollyIn]);
        assert_eq!(told(&several), known);
        assert_eq!(told(&CameraForm::Words), [DollyIn, TiltUp, PanLeft]);
        assert_eq!(told(&FOLLOWS), []);
    }

    #[test]
    fn words_lose_amounts_and_timing_and_what_no_move_says_of_the_lens() {
        let dolly = [go(DollyIn, 2.0, 0, 4)];
        let inexact = CameraLoss::AmountsAndTiming;
        assert_eq!(lost(&CameraForm::Words, &dolly, true), [inexact]);
        assert_eq!(lost(&CameraForm::Words, &[], true), [], "it rests");

        let mut keys = CameraPath::default().keys().to_vec();
        keys.push(CameraKey {
            time: Rational::whole(2),
            ..keys[0]
        });
        keys[1].camera.focus_distance = Millionths::new(9.0).unwrap();
        let wish = CameraWish {
            path: CameraPath::new(keys).unwrap(),
            fit: CameraFit::Any,
            opens_on_an_image: true,
        };
        let four = Rational::whole(4);
        let lens = [CameraLoss::LensChange];
        assert_eq!(CameraForm::Words.losses(&wish, four), lens);
        assert_eq!(POSES.losses(&wish, four), lens);
        assert_eq!(FOLLOWS.losses(&wish, four), []);
    }

    #[test]
    fn without_a_first_image_the_opening_framing_is_lost_whatever_the_form() {
        let opening = CameraLoss::OpeningFraming;
        assert_eq!(lost(&FOLLOWS, &[], false), [opening]);
        assert!(!opening.is_of_motion());
        let dolly = [go(DollyIn, 2.0, 0, 4)];
        assert!(lost(&CameraForm::Words, &dolly, false).contains(&opening));
    }

    #[test]
    fn what_the_camera_does_after_the_clip_is_lost_and_not_told() {
        let moves = [go(DollyIn, 2.0, 0, 6), go(PanLeft, 30.0, 5, 6)];
        let end = Rational::whole(4);
        let after = CameraLoss::AfterTheEnd { end };

        assert_eq!(lost(&FOLLOWS, &moves, true), [after]);
        let path = CameraPath::default().with_moves(&moves).unwrap();
        let told = CameraForm::Words.told(&path, end);
        assert_eq!(told.len(), 1);
        assert_eq!((told[0].direction, told[0].end), (DollyIn, end));

        // One that only rests there loses nothing.
        let mut keys = CameraPath::default().keys().to_vec();
        keys.push(CameraKey {
            time: Rational::whole(9),
            ..keys[0]
        });
        assert!(!CameraPath::new(keys).unwrap().changes_after(end));
    }

    /// Compile asks this of every Endpoint, after every edit.
    #[test]
    fn a_path_with_a_key_at_every_frame_is_read_in_a_moment() {
        let mut keys = CameraPath::default().keys().to_vec();
        for frame in 1..720 {
            let mut camera = keys[0].camera;
            let wobble = |by: f64| Millionths::new((f64::from(frame) * by).sin()).unwrap();
            camera.position = [wobble(0.7), wobble(1.3), wobble(2.1)];
            keys.push(CameraKey {
                time: Rational::new(i64::from(frame), 24).unwrap(),
                camera,
            });
        }
        let path = CameraPath::new(keys).unwrap();
        let started = std::time::Instant::now();
        CameraForm::Words.told(&path, Rational::whole(30));
        let took = started.elapsed();
        assert!(took.as_secs_f64() < 1.0, "{took:?}");
    }

    #[test]
    fn a_move_is_one_plain_sentence() {
        let said = |moved: CameraMove| moved.to_string();

        assert_eq!(
            said(go(PanLeft, 30.0, 0, 2)),
            "The camera pans left by 30 degrees, from second 0 to second 2."
        );
        let mut dolly = go(DollyIn, 1.256, 0, 4);
        dolly.start = Rational::new(3, 2).unwrap();
        assert_eq!(
            said(dolly),
            "The camera moves forward by 1.26 m, from second 1.5 to second 4."
        );
        let every = MoveDirection::ALL.map(|direction| said(go(direction, 2.0, 0, 1)));
        for (at, sentence) in every.iter().enumerate() {
            assert!(!every[..at].contains(sentence), "{sentence} says two Moves");
        }
    }
}
