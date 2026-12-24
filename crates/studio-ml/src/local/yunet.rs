//! YuNet: where the faces are in each Frame of an image or a video.
//!
//! This is what OpenCV's `FaceDetectorYN` does with the same file, which is
//! what the Model's publisher uses it through:
//! <https://github.com/opencv/opencv/blob/4.x/modules/objdetect/src/face_detect.cpp>.

use ort::session::Session;
use ort::value::TensorRef;
use studio_core::{
    Confidence, Face, FaceLandmarks, Faces, FacesInFrame, Frame, JobFailure, JobOutput, MediaRef,
    MediaSpec, Point, Value,
};

use super::pictures::{Pictures, invalid};
use super::{NoResult, Task, onnx};
use crate::weights::Lease;

/// The strides of the Model's three grids of anchors, in pixels.
const STRIDES: [usize; 3] = [8, 16, 32];
/// What a picture's sides must be a multiple of: the largest stride.
const STEP: usize = 32;
/// The longest side of the pictures it is shown. Its publisher says that it
/// finds faces 10 to 300 pixels wide. So in a picture this large it finds
/// those that take a sixtieth of the longer side, and those that fill half of
/// it. In larger ones it sees parts of a close-up as faces.
const LONGEST: u32 = 640;
/// The least sure face worth reporting. Whoever needs surer ones can go by
/// their confidence.
const LEAST: f32 = 0.6;
/// How much two boxes may share, of all they cover together, and be two faces.
const OVERLAP: f32 = 0.3;

/// Finds the faces in `media`, one of `task`'s inputs.
pub(super) fn detect(
    task: &Task,
    weights: &Lease,
    media: &MediaRef,
) -> Result<Vec<JobOutput>, NoResult> {
    let expected = match &media.spec {
        MediaSpec::Image(_) => 1,
        MediaSpec::Video(video) => video.frames,
        MediaSpec::Audio(_) => return Err(invalid("sound shows no faces").into()),
    };
    if expected > Faces::MOST_FRAMES as u64 {
        return Err(too_long().into());
    }
    let mut pictures = Pictures::open(task, media, (LONGEST, LONGEST))?;
    let mut model = YuNet {
        session: onnx::open(weights, &task.build.manifest.files[0].name)?,
        picture: Vec::new(),
    };
    let mut frames = Vec::new();
    while let Some(picture) = pictures.next()? {
        if frames.len() == Faces::MOST_FRAMES {
            return Err(too_long().into());
        }
        frames.push(FacesInFrame {
            pts: picture.pts,
            faces: model.faces(&picture)?,
        });
        task.model_progress((frames.len() as f32 / expected.max(1) as f32).min(1.0));
    }
    if frames.is_empty() {
        return Err(pictures.none().into());
    }
    let faces = Faces::new(frames).expect("no more than it holds");
    Ok(vec![JobOutput::Value(Value::Faces(faces))])
}

fn too_long() -> JobFailure {
    invalid(format!(
        "it finds the faces in {} Frames at most",
        Faces::MOST_FRAMES
    ))
}

struct YuNet {
    session: Session,
    /// The last picture as the Model took it, whose memory the next reuses.
    picture: Vec<f32>,
}

/// A face as the Model says it, in pixels.
struct Candidate {
    score: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    /// x and y of the right eye, the left eye, the nose, and the right and the
    /// left corner of the mouth.
    landmarks: [[f32; 2]; 5],
}

impl YuNet {
    /// The faces in `picture`, the surest first.
    fn faces(&mut self, picture: &Frame) -> Result<Vec<Face>, NoResult> {
        let (width, height) = (picture.width as usize, picture.height as usize);
        let (columns, rows) = (width.next_multiple_of(STEP), height.next_multiple_of(STEP));
        self.fill(picture, columns, rows);
        let input = TensorRef::from_array_view(([1, 3, rows, columns], &self.picture[..]))?;
        let outputs = self.session.run(ort::inputs!["input" => input])?;

        let mut candidates = Vec::new();
        for stride in STRIDES {
            let across = columns / stride;
            let anchors = across * (rows / stride);
            let output = |name: &str, each: usize| {
                onnx::numbers(&outputs, &format!("{name}_{stride}"), anchors * each)
            };
            let (class, object) = (output("cls", 1)?, output("obj", 1)?);
            let (boxes, points) = (output("bbox", 4)?, output("kps", 10)?);
            for anchor in 0..anchors {
                let score = (class[anchor].clamp(0.0, 1.0) * object[anchor].clamp(0.0, 1.0)).sqrt();
                if score.is_nan() || score < LEAST {
                    continue;
                }
                let place = [(anchor % across) as f32, (anchor / across) as f32];
                let stride = stride as f32;
                let at = &boxes[anchor * 4..][..4];
                let centre = [(place[0] + at[0]) * stride, (place[1] + at[1]) * stride];
                let half = [at[2].exp() * stride / 2.0, at[3].exp() * stride / 2.0];
                let points = &points[anchor * 10..][..10];
                candidates.push(Candidate {
                    score,
                    left: centre[0] - half[0],
                    top: centre[1] - half[1],
                    right: centre[0] + half[0],
                    bottom: centre[1] + half[1],
                    landmarks: std::array::from_fn(|i| {
                        [0, 1].map(|axis| (points[2 * i + axis] + place[axis]) * stride)
                    }),
                });
            }
        }
        let (width, height) = (width as f32, height as f32);
        // The picture ends before what was added to it does.
        candidates.retain(|face| {
            face.right > 0.0 && face.bottom > 0.0 && face.left < width && face.top < height
        });
        let kept = distinct(candidates).into_iter();
        let faces = kept.filter_map(|face| face.within(width, height));
        Ok(faces.take(Faces::MOST_IN_FRAME).collect())
    }

    /// Makes `picture` what the Model takes: planes of blue, green and red
    /// from 0 to 255, `columns` × `rows` large, black where the picture ends.
    fn fill(&mut self, picture: &Frame, columns: usize, rows: usize) {
        self.picture.clear();
        self.picture.resize(3 * columns * rows, 0.0);
        let planes = self.picture.chunks_exact_mut(columns * rows);
        for (plane, channel) in planes.zip([2, 1, 0]) {
            let lines = picture.data.chunks_exact(3 * picture.width as usize);
            for (to, from) in plane.chunks_exact_mut(columns).zip(lines) {
                for (to, pixel) in to.iter_mut().zip(from.chunks_exact(3)) {
                    *to = f32::from(pixel[channel]);
                }
            }
        }
    }
}

impl Candidate {
    fn area(&self) -> f32 {
        (self.right - self.left) * (self.bottom - self.top)
    }

    /// How much this and `other` share, of all they cover together.
    fn overlap(&self, other: &Candidate) -> f32 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        let shared = width.max(0.0) * height.max(0.0);
        shared / (self.area() + other.area() - shared)
    }

    /// Relative to a picture of `width` × `height`. `None` if the Model gave
    /// something that is no number.
    fn within(&self, width: f32, height: f32) -> Option<Face> {
        let point = |[x, y]: [f32; 2]| Point::new(x / width, y / height);
        let [right_eye, left_eye, nose, right_mouth, left_mouth] = self.landmarks.map(point);
        Some(Face {
            top_left: point([self.left, self.top])?,
            bottom_right: point([self.right, self.bottom])?,
            landmarks: FaceLandmarks {
                right_eye: right_eye?,
                left_eye: left_eye?,
                nose: nose?,
                right_mouth: right_mouth?,
                left_mouth: left_mouth?,
            },
            confidence: Confidence::new(self.score)?,
        })
    }
}

/// The surest of `candidates` first, without those that are most likely one
/// of the surer faces again.
fn distinct(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if kept.iter().all(|face| face.overlap(&candidate) <= OVERLAP) {
            kept.push(candidate);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(score: f32, left: f32, side: f32) -> Candidate {
        Candidate {
            score,
            left,
            top: 0.0,
            right: left + side,
            bottom: side,
            landmarks: [[left, 0.0]; 5],
        }
    }

    #[test]
    fn of_boxes_that_share_much_only_the_surest_is_a_face() {
        // The second shares a third of what it and the first cover, the third
        // a quarter.
        let found = distinct(vec![
            square(0.7, 5.0, 10.0),
            square(0.9, 0.0, 10.0),
            square(0.8, 6.0, 10.0),
        ]);

        let scores: Vec<_> = found.iter().map(|face| face.score).collect();
        assert_eq!(scores, [0.9, 0.8]);
    }

    #[test]
    fn a_face_beyond_the_edge_keeps_its_place_and_no_number_is_no_face() {
        let face = square(0.9, -25.0, 50.0).within(100.0, 200.0).unwrap();

        assert_eq!(face.top_left, Point::new(-0.25, 0.0).unwrap());
        assert_eq!(face.bottom_right, Point::new(0.25, 0.25).unwrap());
        assert_eq!(square(0.9, f32::NAN, 50.0).within(100.0, 200.0), None);
    }
}
