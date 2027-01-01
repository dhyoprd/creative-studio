//! A Shot's virtual camera (ADR-0010): what a key of its Camera Path holds,
//! and the one evaluator that says where the camera is at any time. The
//! preview, the Camera Moves and every Provider adapter ask it, so what the
//! user sees is what is sent.
//!
//! World space follows glTF: right-handed, Y up, the camera looking down −Z,
//! in metres.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera_moves::MoveDirection;
use crate::error::Error;
use crate::fitting::seconds as in_seconds;
use crate::model::{EditRate, Format};
use crate::time::{Rational, TimeRange};

/// A number in whole millionths of its unit, such as 1,600,000 for 1.6 m. It
/// is exact: it is compared, hashed, stored and sent as what it is.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(try_from = "i64", into = "i64")]
pub struct Millionths(
    #[schemars(range(min = -1_000_000_000_000_i64, max = 1_000_000_000_000_i64))] i64,
);

impl Millionths {
    pub const ZERO: Millionths = Millionths(0);
    pub const ONE: Millionths = Millionths(1_000_000);
    /// A million of the unit. No camera is further away, and every number up
    /// to it has an exact `f64`.
    pub const MAX: Millionths = Millionths(1_000_000_000_000);

    /// The nearest to `value`. `None` if that is no number, or out of range.
    pub fn new(value: f64) -> Option<Millionths> {
        let millionths = (value * 1e6).round();
        // A cast from a float saturates, and what isn't a number becomes 0.
        let is_in_range = millionths.abs() <= Self::MAX.0 as f64;
        is_in_range.then_some(Millionths(millionths as i64))
    }

    /// This many whole ones, or as near to that as is in range.
    pub const fn whole(ones: i32) -> Millionths {
        match Self::from_millionths(ones as i64 * Self::ONE.0) {
            Some(whole) => whole,
            None if ones < 0 => Millionths(-Self::MAX.0),
            None => Self::MAX,
        }
    }

    /// `None` if that many are out of range.
    pub const fn from_millionths(millionths: i64) -> Option<Millionths> {
        if millionths.unsigned_abs() <= Self::MAX.0.unsigned_abs() {
            Some(Millionths(millionths))
        } else {
            None
        }
    }

    pub const fn millionths(self) -> i64 {
        self.0
    }

    /// What is left of it after as many whole `turn`s as fit, from 0 to less
    /// than one.
    pub(crate) fn wrapped(self, turn: Millionths) -> Millionths {
        Millionths(self.0.rem_euclid(turn.0))
    }

    /// In its unit.
    pub fn value(self) -> f64 {
        self.0 as f64 / 1e6
    }
}

impl TryFrom<i64> for Millionths {
    type Error = String;

    fn try_from(millionths: i64) -> Result<Millionths, String> {
        Millionths::from_millionths(millionths)
            .ok_or_else(|| format!("{millionths} millionths are out of range"))
    }
}

impl From<Millionths> for i64 {
    fn from(millionths: Millionths) -> i64 {
        millionths.0
    }
}

/// How large a camera's sensor is, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Sensor {
    pub width: Millionths,
    pub height: Millionths,
}

impl Sensor {
    /// 36×24 mm, by which focal lengths are commonly quoted.
    pub const FULL_FRAME: Sensor = Sensor {
        width: Millionths(36_000_000),
        height: Millionths(24_000_000),
    };
}

/// The whole of a virtual camera at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Camera {
    /// Where it is, as x, y and z in metres.
    pub position: [Millionths; 3],
    /// How it is turned: the unit quaternion x, y, z, w that takes a camera
    /// looking down −Z with Y up to this one. A Camera Path keeps it
    /// normalised, and of its two forms the one with a positive `w`.
    pub rotation: [Millionths; 4],
    /// In millimetres.
    pub focal_length: Millionths,
    pub sensor: Sensor,
    /// How far away it is focused, in metres.
    pub focus_distance: Millionths,
    /// `None` for a lens that keeps everything sharp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f_stop: Option<Millionths>,
}

impl Default for Camera {
    /// At eye height, 4 m from the origin, looking at it and focused on it
    /// through a 35 mm lens.
    fn default() -> Camera {
        Camera {
            position: [0, 1_600_000, 3_666_061].map(Millionths),
            rotation: [-204_310, 0, 0, 978_906].map(Millionths),
            focal_length: Millionths(35_000_000),
            sensor: Sensor::FULL_FRAME,
            focus_distance: Millionths(4_000_000),
            f_stop: None,
        }
    }
}

/// How a camera, or anything else, is turned, as on a tripod's head: it rolls about its line of
/// sight, then tilts, and then pans about the world's up. In degrees, and
/// positive clockwise, up and to the right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraAngles {
    pub pan: f64,
    pub tilt: f64,
    pub roll: f64,
}

impl CameraAngles {
    /// Those of a rotation as [`Camera::rotation`] is one.
    pub fn of(rotation: [Millionths; 4]) -> CameraAngles {
        let [right, up, backward] = axes(rotation);
        let tilt = (-backward[1]).clamp(-1.0, 1.0).asin();
        // Straight up or down a pan and a roll are the same: it is all pan.
        let (pan, roll) = match right[1].hypot(up[1]) > 1e-6 {
            true => (backward[0].atan2(backward[2]), right[1].atan2(up[1])),
            false => ((-right[2]).atan2(right[0]), 0.0),
        };
        CameraAngles {
            pan: -pan.to_degrees(),
            tilt: tilt.to_degrees(),
            roll: -roll.to_degrees(),
        }
    }

    /// The rotation with these.
    pub fn rotation(self) -> [Millionths; 4] {
        let roll = about([0.0, 0.0, 1.0], -self.roll.to_radians());
        let tilt = about([1.0, 0.0, 0.0], self.tilt.to_radians());
        let pan = about([0.0, 1.0, 0.0], -self.pan.to_radians());
        rounded(followed(followed(roll, tilt), pan))
    }
}

/// Where `rotation` takes x, y and z.
fn axes(rotation: [Millionths; 4]) -> [[f64; 3]; 3] {
    let rotation = at_length_one(rotation);
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| turned(axis, rotation))
}

fn at_length_one(rotation: [Millionths; 4]) -> [f64; 4] {
    let rotation = rotation.map(Millionths::value);
    let size = length(rotation);
    rotation.map(|x| x / size)
}

/// Which part of the sensor makes the picture, and how much of the world is
/// in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Framing {
    /// How large the part is, in millimetres. It is in the sensor's middle.
    pub width: Millionths,
    pub height: Millionths,
    /// How much of the world is in the picture from its left to its right
    /// edge, in degrees.
    pub horizontal_view: Millionths,
    /// The same from its top to its bottom edge.
    pub vertical_view: Millionths,
}

impl Camera {
    /// The camera's own right, up and backward directions in the world, each
    /// of length 1. It looks opposite to the last.
    pub fn axes(&self) -> [[f64; 3]; 3] {
        axes(self.rotation)
    }

    /// Its rotation as three turns from looking down −Z.
    pub fn angles(&self) -> CameraAngles {
        CameraAngles::of(self.rotation)
    }

    /// The same camera turned as `angles` say.
    pub fn turned_to(self, angles: CameraAngles) -> Camera {
        Camera {
            rotation: angles.rotation(),
            ..self
        }
    }

    /// Its rotation at length 1 exactly, which in millionths it only nearly
    /// has.
    pub(crate) fn unit_rotation(&self) -> [f64; 4] {
        at_length_one(self.rotation)
    }

    /// What of the sensor makes a picture of `format`'s shape: the largest
    /// area of that shape that fits, as in a cropped camera.
    pub fn framing(&self, format: Format) -> Framing {
        let [width, height] = self.framed(format);
        let focal_length = self.focal_length.value();
        let view = |size: f64| 2.0 * (size / (2.0 * focal_length)).atan().to_degrees();
        // Every part is no larger than what it is a part of.
        let exact = |value| Millionths::new(value).unwrap_or(Millionths::MAX);
        Framing {
            width: exact(width),
            height: exact(height),
            horizontal_view: exact(view(width)),
            vertical_view: exact(view(height)),
        }
    }

    /// The width and height of the framed part of the sensor, in millimetres.
    pub fn framed(&self, format: Format) -> [f64; 2] {
        let (width, height) = (self.sensor.width.value(), self.sensor.height.value());
        let shape = f64::from(format.width()) / f64::from(format.height());
        if width / height > shape {
            [height * shape, height]
        } else {
            [width, width / shape]
        }
    }
}

/// One moment of a Camera Path, and the camera there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CameraKey {
    /// In seconds from the start of the Shot.
    pub time: Rational,
    pub camera: Camera,
}

/// Why a camera, or a change of one, is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum CameraProblem {
    #[error("it has no key")]
    NoKeys,
    #[error("it has more than {most} keys")]
    TooManyKeys { most: u32 },
    #[error("it has two keys at {}", in_seconds(*time))]
    SameTime { time: Rational },
    #[error("{} is before the Shot starts", in_seconds(*time))]
    BeforeStart { time: Rational },
    /// All four of a rotation's numbers are 0.
    #[error("the key at {} has no rotation", in_seconds(*time))]
    NoRotation { time: Rational },
    #[error("the key at {} has a focal length that isn't positive", in_seconds(*time))]
    LensNotPositive { time: Rational },
    #[error("the key at {} has a sensor whose size isn't positive", in_seconds(*time))]
    SensorNotPositive { time: Rational },
    #[error("the key at {} has a focus distance that isn't positive", in_seconds(*time))]
    FocusNotPositive { time: Rational },
    #[error("the key at {} has an f-stop that isn't positive", in_seconds(*time))]
    FStopNotPositive { time: Rational },
    /// A Move takes no time.
    #[error("a Move from {} to {} takes no time", in_seconds(*start), in_seconds(*end))]
    EmptySpan { start: Rational, end: Rational },
    /// A Move goes nowhere, or a zoom gets no longer or shorter.
    #[error("a Move by {} changes nothing, or goes the other way", amount.value())]
    AmountTooSmall {
        direction: MoveDirection,
        amount: Millionths,
    },
    /// A Move takes the camera further than any number here goes.
    #[error("a Move takes the camera out of range at {}", in_seconds(*time))]
    OutOfRange { time: Rational },
}

/// The most keys a Camera Path has: one at every Frame of a few minutes.
pub(crate) const MOST_KEYS: usize = 10_000;

/// The keyframed motion and lens of a Set's virtual camera, in Shot-local
/// time. It has at least one key, in order of time, and each is sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawCameraPath", into = "RawCameraPath")]
pub struct CameraPath {
    keys: Vec<CameraKey>,
}

/// The wire form of [`CameraPath`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "CameraPath")]
struct RawCameraPath {
    #[schemars(length(min = 1, max = 10_000))]
    keys: Vec<CameraKey>,
}

impl TryFrom<RawCameraPath> for CameraPath {
    type Error = CameraProblem;

    fn try_from(raw: RawCameraPath) -> Result<CameraPath, CameraProblem> {
        CameraPath::new(raw.keys)
    }
}

impl From<CameraPath> for RawCameraPath {
    fn from(path: CameraPath) -> RawCameraPath {
        RawCameraPath { keys: path.keys }
    }
}

impl Default for CameraPath {
    /// The camera of a Shot that nobody has directed: it stands still.
    fn default() -> CameraPath {
        CameraPath {
            keys: vec![CameraKey {
                time: Rational::ZERO,
                camera: Camera::default(),
            }],
        }
    }
}

impl CameraPath {
    /// The path through `keys`, given in any order. Their rotations are
    /// normalised.
    pub fn new(mut keys: Vec<CameraKey>) -> Result<CameraPath, CameraProblem> {
        if keys.is_empty() {
            return Err(CameraProblem::NoKeys);
        }
        if keys.len() > MOST_KEYS {
            let most = MOST_KEYS as u32;
            return Err(CameraProblem::TooManyKeys { most });
        }
        keys.sort_by_key(|key| key.time);
        if let Some(two) = keys.windows(2).find(|two| two[0].time == two[1].time) {
            return Err(CameraProblem::SameTime { time: two[0].time });
        }
        for CameraKey { time, camera } in &mut keys {
            let time = *time;
            if time < Rational::ZERO {
                return Err(CameraProblem::BeforeStart { time });
            }
            camera.rotation =
                normalised(camera.rotation).ok_or(CameraProblem::NoRotation { time })?;
            let is_positive = |value: Millionths| value > Millionths::ZERO;
            if !is_positive(camera.focal_length) {
                return Err(CameraProblem::LensNotPositive { time });
            }
            if !is_positive(camera.sensor.width) || !is_positive(camera.sensor.height) {
                return Err(CameraProblem::SensorNotPositive { time });
            }
            if !is_positive(camera.focus_distance) {
                return Err(CameraProblem::FocusNotPositive { time });
            }
            if !camera.f_stop.is_none_or(is_positive) {
                return Err(CameraProblem::FStopNotPositive { time });
            }
        }
        Ok(CameraPath { keys })
    }

    /// At least one, in order of time.
    pub fn keys(&self) -> &[CameraKey] {
        &self.keys
    }

    /// This path with `key` in place of the one at its time, if there is one,
    /// or else added to it.
    pub fn with(&self, key: CameraKey) -> Result<CameraPath, CameraProblem> {
        let others = self.keys.iter().filter(|other| other.time != key.time);
        CameraPath::new(others.copied().chain([key]).collect())
    }

    /// This path without the key at `time`, if there is one. The last one that
    /// is left can't be taken.
    pub fn without(&self, time: Rational) -> Result<CameraPath, CameraProblem> {
        let others = self.keys.iter().filter(|key| key.time != time);
        CameraPath::new(others.copied().collect())
    }

    /// This path with the key at `from`, if there is one, at `to` instead,
    /// where no other may be.
    pub fn retimed(&self, from: Rational, to: Rational) -> Result<CameraPath, CameraProblem> {
        let mut keys = self.keys.clone();
        if let Some(key) = keys.iter_mut().find(|key| key.time == from) {
            key.time = to;
        }
        CameraPath::new(keys)
    }

    /// This path with `sensor` at every key.
    pub fn with_sensor(&self, sensor: Sensor) -> Result<CameraPath, CameraProblem> {
        let mut keys = self.keys.clone();
        for key in &mut keys {
            key.camera.sensor = sensor;
        }
        CameraPath::new(keys)
    }

    /// Whether the camera is the same all the time.
    pub fn is_still(&self) -> bool {
        self.keys
            .iter()
            .all(|key| key.camera == self.keys[0].camera)
    }

    /// The camera at `time`, in seconds from the start of the Shot. The first
    /// key holds before it, and the last one after it. Between two keys
    ///
    /// - the position follows a cubic spline through all keys, which slows
    ///   and turns gradually at each one it goes on from. Where a key equals
    ///   its neighbour the camera rests between them, and what leads there
    ///   and away ends as at the end of the path
    /// - the rotation takes the shorter way, evenly
    /// - the focal length changes evenly by its logarithm, so that a zoom
    ///   looks even
    /// - the focus distance and the f-stop change evenly, and there is an
    ///   f-stop only if both keys have one
    /// - the sensor is that of the key before.
    pub fn at(&self, time: Rational) -> Camera {
        let after = self.keys.partition_point(|key| key.time <= time);
        if after == 0 {
            return self.keys[0].camera;
        }
        let before = after - 1;
        let (from, Some(to)) = (&self.keys[before], self.keys.get(after)) else {
            return self.keys[before].camera;
        };
        if from.time == time || from.camera == to.camera {
            return from.camera;
        }
        let begun = seconds(from.time);
        let share = (seconds(time) - begun) / (seconds(to.time) - begun);
        let (a, b) = (&from.camera, &to.camera);
        let even = |a: Millionths, b: Millionths| a.value() + (b.value() - a.value()) * share;
        // Between two numbers in range is another.
        let between = |value: f64| Millionths::new(value).unwrap_or(Millionths::MAX);
        let lens = (b.focal_length.value() / a.focal_length.value()).powf(share);
        Camera {
            position: self.position_after(before, share).map(between),
            rotation: rounded(slerp(a.unit_rotation(), b.unit_rotation(), share)),
            focal_length: between(a.focal_length.value() * lens),
            sensor: a.sensor,
            focus_distance: between(even(a.focus_distance, b.focus_distance)),
            f_stop: a.f_stop.zip(b.f_stop).map(|(a, b)| between(even(a, b))),
        }
    }

    /// Where the camera is `share` of the way from the key `from` to the
    /// next, on a cubic Hermite curve.
    fn position_after(&self, from: usize, share: f64) -> [f64; 3] {
        let position = |key: usize| self.keys[key].camera.position.map(Millionths::value);
        let (a, b) = (position(from), position(from + 1));
        let Some(speed) = self.velocity_after(from) else {
            return a;
        };
        let before = from.checked_sub(1).and_then(|key| self.velocity_after(key));
        let after = self.velocity_after(from + 1);
        let leaving = before.map_or(speed, |before| through(before, speed));
        let arriving = after.map_or(speed, |after| through(speed, after));
        let length = seconds(self.keys[from + 1].time) - seconds(self.keys[from].time);
        let (t, t2, t3) = (share, share.powi(2), share.powi(3));
        std::array::from_fn(|i| {
            a[i] * (2.0 * t3 - 3.0 * t2 + 1.0)
                + b[i] * (3.0 * t2 - 2.0 * t3)
                + leaving[i] * length * (t3 - 2.0 * t2 + t)
                + arriving[i] * length * (t3 - t2)
        })
    }

    /// How fast the camera goes from the key `from` to the next, on average.
    /// `None` if there is no next key or the camera rests until it.
    fn velocity_after(&self, from: usize) -> Option<[f64; 3]> {
        let (a, b) = (self.keys.get(from)?, self.keys.get(from + 1)?);
        if a.camera.position == b.camera.position {
            return None;
        }
        let length = seconds(b.time) - seconds(a.time);
        let (a, b) = (a.camera.position, b.camera.position);
        Some(std::array::from_fn(|i| {
            (b[i].value() - a[i].value()) / length
        }))
    }

    /// The cameras `times` ask for, framed for `format`.
    pub fn sample(&self, times: &CameraTimes, format: Format) -> Result<Vec<CameraSample>, Error> {
        let sample = |time| {
            let camera = self.at(time);
            CameraSample {
                time,
                camera,
                framing: camera.framing(format),
            }
        };
        Ok(times.list()?.into_iter().map(sample).collect())
    }
}

/// How fast the camera is at a key it comes to at `before` and leaves at
/// `after`, neither of which is no speed at all: in the direction halfway
/// between, at the harmonic mean of the two, less the sharper it turns. So it
/// never overshoots a key by which it slows down or turns back, and a
/// straight, even path stays one however many keys are on it.
fn through(before: [f64; 3], after: [f64; 3]) -> [f64; 3] {
    let (coming, going) = (length(before), length(after));
    std::array::from_fn(|i| (before[i] * going + after[i] * coming) / (coming + going))
}

/// Which moments of a Shot's camera are asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CameraTimes {
    /// `rate` times a second from the start of `span`, up to its end but not
    /// at it, as Frames are.
    Rate { rate: EditRate, span: TimeRange },
    /// Each of these, in seconds from the start of the Shot.
    At(Vec<Rational>),
}

/// The most moments one query asks for: an hour at 24 a second, and a bit.
const MOST_SAMPLES: usize = 100_000;

impl CameraTimes {
    fn list(&self) -> Result<Vec<Rational>, Error> {
        let refused = |reason: String| Error::InvalidArgument { reason };
        let too_many = || refused(format!("a query gives at most {MOST_SAMPLES} cameras"));
        let times = match self {
            CameraTimes::At(times) if times.len() > MOST_SAMPLES => return Err(too_many()),
            CameraTimes::At(times) => times.clone(),
            CameraTimes::Rate { rate, span } => {
                let mut times = Vec::new();
                for frame in 0i64.. {
                    let since = Rational::new(frame * i64::from(rate.den()), rate.num())?;
                    let time = span.start.checked_add(since);
                    let time = time.ok_or_else(|| refused("a time is out of range".to_owned()))?;
                    if time >= span.end {
                        break;
                    }
                    if times.len() == MOST_SAMPLES {
                        return Err(too_many());
                    }
                    times.push(time);
                }
                times
            }
        };
        match times.iter().find(|time| **time < Rational::ZERO) {
            Some(&time) => Err(CameraProblem::BeforeStart { time }.into()),
            None => Ok(times),
        }
    }
}

/// A Shot's camera at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CameraSample {
    /// In seconds from the start of the Shot.
    pub time: Rational,
    pub camera: Camera,
    /// For the project's primary Format.
    pub framing: Framing,
}

/// `time` in seconds, for arithmetic that isn't exact anyway.
pub(crate) fn seconds(time: Rational) -> f64 {
    time.num() as f64 / f64::from(time.den())
}

pub(crate) fn length<const N: usize>(vector: [f64; N]) -> f64 {
    vector.iter().map(|x| x * x).sum::<f64>().sqrt()
}

/// How far the length of a unit vector may be from 1 because its numbers were
/// rounded, and a bit.
const ROUNDING: f64 = 2e-6;

/// `vector` at length 1. One that is as near to that as millionths allow stays
/// as it is, so that doing it again changes nothing. `None` if it is all 0.
pub(crate) fn unit<const N: usize>(vector: [Millionths; N]) -> Option<[Millionths; N]> {
    let values = vector.map(Millionths::value);
    let size = length(values);
    if size == 0.0 {
        return None;
    }
    if (size - 1.0).abs() <= ROUNDING {
        return Some(vector);
    }
    Some(values.map(|x| Millionths::new(x / size).unwrap_or_default()))
}

/// The quaternion `rotation` as a [`unit`], and the one of the two that mean it
/// that is kept. `None` if it is no rotation.
pub(crate) fn normalised(rotation: [Millionths; 4]) -> Option<[Millionths; 4]> {
    unit(rotation).map(upright)
}

/// The unit quaternion `rotation` as a Camera Path keeps it.
pub(crate) fn rounded(rotation: [f64; 4]) -> [Millionths; 4] {
    let size = length(rotation);
    upright(rotation.map(|x| Millionths::new(x / size).unwrap_or_default()))
}

/// Of the two quaternions that mean `rotation`, the one whose last number
/// that isn't 0 is positive.
fn upright(rotation: [Millionths; 4]) -> [Millionths; 4] {
    let last = rotation.iter().rev().find(|x| **x != Millionths::ZERO);
    if last.is_some_and(|x| *x < Millionths::ZERO) {
        rotation.map(|x| Millionths(-x.0))
    } else {
        rotation
    }
}

/// `share` of the way from the rotation `a` to `b`, by the shorter way.
fn slerp(a: [f64; 4], b: [f64; 4], share: f64) -> [f64; 4] {
    let dot: f64 = a.iter().zip(b).map(|(a, b)| a * b).sum();
    let b = if dot < 0.0 { b.map(|x| -x) } else { b };
    let angle = dot.abs().min(1.0).acos();
    // So small an angle has no sine to divide by, and needs none.
    let (from, to) = if angle < 1e-6 {
        (1.0 - share, share)
    } else {
        let part = |share: f64| (share * angle).sin() / angle.sin();
        (part(1.0 - share), part(share))
    };
    std::array::from_fn(|i| a[i] * from + b[i] * to)
}

/// The rotation `first` followed by `then`, both about the world's axes.
pub(crate) fn followed(first: [f64; 4], then: [f64; 4]) -> [f64; 4] {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (then, first);
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// The turn by `radians` about `axis`, by the right hand.
pub(crate) fn about(axis: [f64; 3], radians: f64) -> [f64; 4] {
    let (sine, cosine) = (radians / 2.0).sin_cos();
    let [x, y, z] = axis.map(|x| x * sine / length(axis));
    [x, y, z, cosine]
}

/// `rotation` undone.
pub(crate) fn undone([x, y, z, w]: [f64; 4]) -> [f64; 4] {
    [-x, -y, -z, w]
}

/// `vector` turned by the unit quaternion `rotation`.
pub(crate) fn turned([x, y, z]: [f64; 3], rotation: [f64; 4]) -> [f64; 3] {
    let [x, y, z, _] = followed(followed(undone(rotation), [x, y, z, 0.0]), rotation);
    [x, y, z]
}
