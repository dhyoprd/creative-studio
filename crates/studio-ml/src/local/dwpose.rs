//! DWPose: how the people in each Frame of an image or a video hold
//! themselves. One Model finds the people, YOLOX, and another the keypoints of
//! each.
//!
//! This is what the publisher's own code does with the same two files:
//! <https://github.com/IDEA-Research/DWPose/tree/3dca5db79d9f9ffdd378753ddf6ec66535aace88/ControlNet-v1-1-nightly/annotator/dwpose>.
//! With two differences:
//!
//! - A Frame in which it finds nobody has nobody. That code takes the whole
//!   Frame for a person then.
//! - Each Model gets the colours in the order it learnt from: the detector blue
//!   first, the pose Model red first. That code gives both the same.

use ort::session::Session;
use ort::value::TensorRef;
use studio_core::{
    Confidence, Frame, JobFailure, JobOutput, Keypoint, MediaRef, MediaSpec, Point, Pose,
    PoseTrack, PosesInFrame, Value,
};

use super::boxes::{Found, distinct};
use super::pictures::{Pictures, blend};
use super::{NoResult, Task, invalid, onnx};
use crate::weights::Lease;

/// The longest side of the pictures it reads. A person is shown to the pose
/// Model at 384 pixels, so it needs no more of any but the smallest.
const LONGEST: u32 = 4096;

/// The side of the picture the detector takes, in pixels.
const SIDE: usize = 640;
/// The strides of its three grids of anchors, in pixels.
const STRIDES: [usize; 3] = [8, 16, 32];
/// The numbers it gives of each anchor: a box, whether anything is there, and
/// each of the 80 kinds of things in COCO, of which a person is the first.
const EACH: usize = 85;
/// What it takes for the colour of a picture beyond its edge.
const GREY: f32 = 114.0;
/// How sure it must be of a person.
const LEAST: f32 = 0.3;
/// How much two boxes may share, of all they cover together, and be two
/// people.
const OVERLAP: f32 = 0.45;

/// The size of the picture the pose Model takes, in pixels.
const WIDTH: usize = 288;
const HEIGHT: usize = 384;
/// How much larger than a person their picture is.
const ROOM: f64 = 1.25;
/// Into how many places it divides a pixel.
const PLACES: usize = 2;
/// The mean and the spread of red, green and blue in the pictures it learnt
/// from.
const MEAN: [f32; 3] = [123.675, 116.28, 103.53];
const SPREAD: [f32; 3] = [58.395, 57.12, 57.375];

/// Finds the poses in `media`, one of `task`'s inputs.
pub(super) fn estimate(
    task: &Task,
    weights: &Lease,
    media: &MediaRef,
) -> Result<Vec<JobOutput>, NoResult> {
    let expected = match &media.spec {
        MediaSpec::Image(_) => 1,
        MediaSpec::Video(video) => video.frames,
        MediaSpec::Audio(_) => return Err(invalid("sound shows nobody").into()),
        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
            return Err(invalid("3D media has no Frames").into());
        }
    };
    if expected > PoseTrack::MOST_FRAMES as u64 {
        return Err(too_long().into());
    }
    let mut pictures = Pictures::open(task, media, (LONGEST, LONGEST))?;
    // The detector, then the pose Model.
    let files = &task.build.manifest.files;
    let mut detector = onnx::open(weights, &files[0].name)?;
    task.go_on()?;
    let mut model = onnx::open(weights, &files[1].name)?;
    let mut frames = Vec::new();
    while let Some(picture) = pictures.next()? {
        if frames.len() == PoseTrack::MOST_FRAMES {
            return Err(too_long().into());
        }
        let mut poses = Vec::new();
        for person in people(&mut detector, &picture)? {
            task.go_on()?;
            poses.push(pose(&mut model, &picture, &person)?);
        }
        frames.push(PosesInFrame {
            pts: picture.pts,
            people: poses,
        });
        task.model_progress((frames.len() as f32 / expected.max(1) as f32).min(1.0));
    }
    if frames.is_empty() {
        return Err(pictures.none().into());
    }
    let track = PoseTrack::new(frames).expect("no more than it holds");
    Ok(vec![JobOutput::Value(Value::PoseTrack(track))])
}

fn too_long() -> JobFailure {
    invalid(format!(
        "it finds the poses in {} Frames at most",
        PoseTrack::MOST_FRAMES
    ))
}

/// The people `detector` finds in `picture`, in its pixels, the surest first.
fn people(detector: &mut Session, picture: &Frame) -> Result<Vec<Found<()>>, NoResult> {
    let (shown, scale) = shrunk(picture);
    let input = TensorRef::from_array_view(([1, 3, SIDE, SIDE], &shown[..]))?;
    let outputs = detector.run(ort::inputs!["images" => input])?;
    let anchors: usize = STRIDES.iter().map(|stride| (SIDE / stride).pow(2)).sum();
    let mut anchors = onnx::numbers(&outputs, "output", anchors * EACH)?.chunks_exact(EACH);

    let mut found = Vec::new();
    for stride in STRIDES {
        let across = SIDE / stride;
        for (index, anchor) in anchors.by_ref().take(across * across).enumerate() {
            let score = anchor[4] * anchor[5];
            if score.is_nan() || score <= LEAST {
                continue;
            }
            let place = [(index % across) as f32, (index / across) as f32];
            let stride = stride as f32 / scale;
            let centre = [0, 1].map(|axis| (anchor[axis] + place[axis]) * stride);
            let size = [2, 3].map(|side| anchor[side].exp() * stride);
            found.push(Found::around(centre, size, score, ()));
        }
    }
    let (width, height) = (picture.width as f32, picture.height as f32);
    found.retain(|person| person.is_in(width, height));
    let mut people = distinct(found, OVERLAP);
    people.truncate(PoseTrack::MOST_IN_FRAME);
    Ok(people)
}

/// `picture` as the detector takes it: planes of blue, green and red from 0 to
/// 255, in the top left corner of a grey square that it just fits into. Also
/// returns how large it is there, of what it was.
fn shrunk(picture: &Frame) -> (Vec<f32>, f32) {
    let (width, height) = (f64::from(picture.width), f64::from(picture.height));
    let scale = (SIDE as f64 / width).min(SIDE as f64 / height);
    let size = [width, height].map(|side| ((side * scale) as usize).max(1));
    let mut planes = vec![GREY; 3 * SIDE * SIDE];
    for row in 0..size[1] {
        for column in 0..size[0] {
            // The middle of a pixel stays the middle, and there is nothing
            // beyond the outermost ones.
            let at = [(column, size[0], width), (row, size[1], height)].map(|(at, to, from)| {
                ((at as f64 + 0.5) * from / to as f64 - 0.5).clamp(0.0, from - 1.0)
            });
            for (plane, value) in blend(picture, at).into_iter().rev().enumerate() {
                planes[(plane * SIDE + row) * SIDE + column] = value;
            }
        }
    }
    (planes, scale as f32)
}

/// The part of a picture that the pose Model is shown.
struct View {
    middle: [f64; 2],
    /// Pixels of the picture to one of the Model's.
    scale: f64,
}

impl View {
    /// Of `person`, with some room, in the shape the Model takes.
    fn of(person: &Found<()>) -> View {
        let [left, top, right, bottom] =
            [person.left, person.top, person.right, person.bottom].map(f64::from);
        let across = (right - left) * ROOM / WIDTH as f64;
        let down = (bottom - top) * ROOM / HEIGHT as f64;
        View {
            middle: [(left + right) / 2.0, (top + bottom) / 2.0],
            scale: across.max(down),
        }
    }

    /// Where in the picture (`x`, `y`) of the Model's is.
    fn place(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [
            self.middle[0] + (x - WIDTH as f64 / 2.0) * self.scale,
            self.middle[1] + (y - HEIGHT as f64 / 2.0) * self.scale,
        ]
    }

    /// This part of `picture` as the Model takes it: planes of red, green and
    /// blue, by their mean and spread, black where the picture ends.
    fn picture(&self, picture: &Frame) -> Vec<f32> {
        let mut planes = vec![0.0; 3 * WIDTH * HEIGHT];
        for row in 0..HEIGHT {
            for column in 0..WIDTH {
                let at = self.place([column as f64, row as f64]);
                for (channel, value) in blend(picture, at).into_iter().enumerate() {
                    planes[(channel * HEIGHT + row) * WIDTH + column] =
                        (value - MEAN[channel]) / SPREAD[channel];
                }
            }
        }
        planes
    }
}

/// The pose of `person` in `picture`.
fn pose(model: &mut Session, picture: &Frame, person: &Found<()>) -> Result<Pose, NoResult> {
    let view = View::of(person);
    let shown = view.picture(picture);
    let input = TensorRef::from_array_view(([1, 3, HEIGHT, WIDTH], &shown[..]))?;
    let outputs = model.run(ort::inputs!["input" => input])?;
    // How likely each keypoint is at each place across, and at each down.
    let (across, down) = (WIDTH * PLACES, HEIGHT * PLACES);
    let columns = onnx::numbers(&outputs, "simcc_x", Pose::KEYPOINTS * across)?;
    let rows = onnx::numbers(&outputs, "simcc_y", Pose::KEYPOINTS * down)?;

    let size = [picture.width, picture.height].map(f64::from);
    let keypoint = |index: usize| {
        let (column, sure) = likeliest(&columns[index * across..][..across]);
        let (row, as_sure) = likeliest(&rows[index * down..][..down]);
        let place = view.place([column, row].map(|at| at as f64 / PLACES as f64));
        Some(Keypoint {
            at: Point::new((place[0] / size[0]) as f32, (place[1] / size[1]) as f32)?,
            confidence: Confidence::new(sure.min(as_sure))?,
        })
    };
    let keypoints: Option<Vec<Keypoint>> = (0..Pose::KEYPOINTS).map(keypoint).collect();
    let keypoints = keypoints.and_then(|keypoints| keypoints.try_into().ok());
    let keypoints = keypoints.ok_or_else(|| JobFailure::other("the Model gave no numbers"))?;
    Ok(Pose::new(keypoints))
}

/// The first largest of `numbers`: where it is, and what.
fn likeliest(numbers: &[f32]) -> (usize, f32) {
    let first = (0, f32::NEG_INFINITY);
    let all = numbers.iter().copied().enumerate();
    all.fold(first, |best, (at, number)| {
        // One that is no number is kept, to be found out.
        if number > best.1 || number.is_nan() {
            (at, number)
        } else {
            best
        }
    })
}
