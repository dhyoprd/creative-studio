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

use super::boxes::{Found, distinct};
use super::pictures::Pictures;
use super::{NoResult, Task, invalid, onnx};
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
        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
            return Err(invalid("3D media has no Frames").into());
        }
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

/// x and y of the right eye, the left eye, the nose, and the right and the
/// left corner of the mouth, in pixels.
type Landmarks = [[f32; 2]; 5];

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
                let size = [at[2].exp() * stride, at[3].exp() * stride];
                let points = &points[anchor * 10..][..10];
                let landmarks: Landmarks = std::array::from_fn(|i| {
                    [0, 1].map(|axis| (points[2 * i + axis] + place[axis]) * stride)
                });
                candidates.push(Found::around(centre, size, score, landmarks));
            }
        }
        let (width, height) = (width as f32, height as f32);
        // The picture ends before what was added to it does.
        candidates.retain(|face| face.is_in(width, height));
        let kept = distinct(candidates, OVERLAP).into_iter();
        let faces = kept.filter_map(|face| within(&face, width, height));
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

/// `found` relative to a picture of `width` × `height`. `None` if the Model
/// gave something that is no number.
fn within(found: &Found<Landmarks>, width: f32, height: f32) -> Option<Face> {
    let point = |[x, y]: [f32; 2]| Point::new(x / width, y / height);
    let [right_eye, left_eye, nose, right_mouth, left_mouth] = found.with.map(point);
    Some(Face {
        top_left: point([found.left, found.top])?,
        bottom_right: point([found.right, found.bottom])?,
        landmarks: FaceLandmarks {
            right_eye: right_eye?,
            left_eye: left_eye?,
            nose: nose?,
            right_mouth: right_mouth?,
            left_mouth: left_mouth?,
        },
        confidence: Confidence::new(found.score)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_face_beyond_the_edge_keeps_its_place_and_no_number_is_no_face() {
        let square = |left: f32| {
            let landmarks = [[left, 0.0]; 5];
            let found = Found::around([left + 25.0, 25.0], [50.0, 50.0], 0.9, landmarks);
            within(&found, 100.0, 200.0)
        };

        let face = square(-25.0).unwrap();

        assert_eq!(face.top_left, Point::new(-0.25, 0.0).unwrap());
        assert_eq!(face.bottom_right, Point::new(0.25, 0.25).unwrap());
        assert_eq!(square(f32::NAN), None);
    }
}
