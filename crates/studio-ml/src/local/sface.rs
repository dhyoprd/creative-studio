//! SFace: what tells one face from others.
//!
//! This is what OpenCV's `FaceRecognizerSF` does with the same file, which is
//! what the Model's publisher uses it through:
//! <https://github.com/opencv/opencv/blob/4.x/modules/objdetect/src/face_recognize.cpp>.
//!
//! What it makes identifies a person. Nothing here logs it, puts it in a
//! failure or writes it to a file.

use ort::value::TensorRef;
use studio_core::{
    FaceEmbedding, FaceLandmarks, Frame, JobFailure, JobOutput, MediaRef, MediaSpec, Value,
};

use super::pictures::{Pictures, invalid};
use super::{NoResult, Task, onnx};
use crate::weights::Lease;

/// The side of the picture the Model takes, in pixels.
const SIDE: usize = 112;
/// Where the landmarks of a face are in that picture, in the order of
/// [`FaceLandmarks::points`].
const UPRIGHT: [[f64; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];
/// How many numbers it gives.
pub(super) const NUMBERS: usize = 128;
/// The longest side of a crop it reads, far more than any needs.
const LONGEST: u32 = 4096;

/// Embeds the face in `crop`, one of `task`'s inputs, with its `landmarks`.
pub(super) fn embed(
    task: &Task,
    weights: &Lease,
    crop: &MediaRef,
    landmarks: &FaceLandmarks,
) -> Result<Vec<JobOutput>, NoResult> {
    if !matches!(crop.spec, MediaSpec::Image(_)) {
        return Err(invalid("a face crop is an image").into());
    }
    let crop = Pictures::open(task, crop, (LONGEST, LONGEST))?.first()?;
    let turn = Turn::upright(&crop, landmarks)
        .ok_or_else(|| invalid("the landmarks are not those of a face"))?;
    let face = turn.picture(&crop);

    let mut session = onnx::open(weights, &task.build.manifest.files[0].name)?;
    task.go_on()?;
    let input = TensorRef::from_array_view(([1, 3, SIDE, SIDE], &face[..]))?;
    let outputs = session.run(ort::inputs!["data" => input])?;
    let embedding = FaceEmbedding::new(onnx::numbers(&outputs, "fc1", NUMBERS)?)
        .ok_or_else(|| JobFailure::other("the Model gave no embedding"))?;
    Ok(vec![JobOutput::Value(Value::FaceEmbedding(embedding))])
}

/// Turns, scales and moves a place in the Model's picture to one in the crop,
/// both in pixels: (x, y) to (`along`·x - `across`·y, `across`·x + `along`·y),
/// from `from` to `to`.
struct Turn {
    along: f64,
    across: f64,
    from: [f64; 2],
    to: [f64; 2],
}

impl Turn {
    /// The one that brings `landmarks` closest to [`UPRIGHT`], with the least
    /// sum of squared distances and without mirroring. `None` if none does,
    /// such as for landmarks that are all in one place.
    fn upright(crop: &Frame, landmarks: &FaceLandmarks) -> Option<Turn> {
        let size = [f64::from(crop.width), f64::from(crop.height)];
        let points = landmarks.points().map(|point| {
            let share = |millionths: i32| f64::from(millionths) / 1e6;
            [
                share(point.x.millionths()) * size[0],
                share(point.y.millionths()) * size[1],
            ]
        });
        let (to, from) = (middle(&points), middle(&UPRIGHT));
        // From the crop to the Model's picture, by which the distances count.
        let (mut along, mut across, mut spread) = (0.0, 0.0, 0.0);
        for (point, upright) in points.iter().zip(&UPRIGHT) {
            let (x, y) = (point[0] - to[0], point[1] - to[1]);
            let (u, v) = (upright[0] - from[0], upright[1] - from[1]);
            along += x * u + y * v;
            across += x * v - y * u;
            spread += x * x + y * y;
        }
        // The other way round.
        let square = along * along + across * across;
        let turn = Turn {
            along: along * spread / square,
            across: -across * spread / square,
            from,
            to,
        };
        // Within a thousandth of a pixel they are one place.
        let sound = spread > 1e-6 && turn.along.is_finite() && turn.across.is_finite();
        sound.then_some(turn)
    }

    /// The face in `crop` as the Model takes it: planes of red, green and blue
    /// from 0 to 255, black where the crop ends.
    fn picture(&self, crop: &Frame) -> Vec<f32> {
        let mut planes = vec![0.0; 3 * SIDE * SIDE];
        for row in 0..SIDE {
            for column in 0..SIDE {
                let (x, y) = (column as f64 - self.from[0], row as f64 - self.from[1]);
                let at = [
                    self.along * x - self.across * y + self.to[0],
                    self.across * x + self.along * y + self.to[1],
                ];
                for (channel, value) in blend(crop, at).into_iter().enumerate() {
                    planes[(channel * SIDE + row) * SIDE + column] = value;
                }
            }
        }
        planes
    }
}

fn middle(points: &[[f64; 2]; 5]) -> [f64; 2] {
    [0, 1].map(|axis| points.iter().map(|point| point[axis]).sum::<f64>() / 5.0)
}

/// The colour of `crop` at (`x`, `y`), whole numbers of which are the middles
/// of pixels, between those of the four pixels around it.
fn blend(crop: &Frame, [x, y]: [f64; 2]) -> [f32; 3] {
    let (left, top) = (x.floor(), y.floor());
    let (right_share, bottom_share) = (x - left, y - top);
    let mut colour = [0.0; 3];
    for (column, row, share) in [
        (left, top, (1.0 - right_share) * (1.0 - bottom_share)),
        (left + 1.0, top, right_share * (1.0 - bottom_share)),
        (left, top + 1.0, (1.0 - right_share) * bottom_share),
        (left + 1.0, top + 1.0, right_share * bottom_share),
    ] {
        let within = (0.0..f64::from(crop.width)).contains(&column)
            && (0.0..f64::from(crop.height)).contains(&row);
        if within {
            let pixel = 3 * (row as usize * crop.width as usize + column as usize);
            for (sum, &sample) in colour.iter_mut().zip(&crop.data[pixel..pixel + 3]) {
                *sum += share * f64::from(sample);
            }
        }
    }
    // Whole levels, as the pictures it learnt from had.
    colour.map(|sum| sum.round() as f32)
}

#[cfg(test)]
mod tests {
    use studio_core::{ColorMeta, ColorRange, PixelFormat, Point, Rational, YuvMatrix};

    use super::*;

    const LARGE: u32 = 400;

    /// A picture whose red says how far right a pixel is and whose green how
    /// far down.
    fn slopes() -> Frame {
        let pixel = |i: u32| [(i % LARGE / 2) as u8, (i / LARGE / 2) as u8, 7];
        Frame {
            pts: Rational::ZERO,
            width: LARGE,
            height: LARGE,
            format: PixelFormat::Rgb8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: (0..LARGE * LARGE).flat_map(pixel).collect(),
        }
    }

    fn landmarks(place: impl Fn([f64; 2]) -> [f64; 2]) -> FaceLandmarks {
        let points = UPRIGHT.map(|upright| {
            let [x, y] = place(upright).map(|at| (at / f64::from(LARGE)) as f32);
            Point::new(x, y).unwrap()
        });
        points.into()
    }

    #[test]
    fn a_face_that_is_turned_scaled_and_moved_is_put_upright() {
        // Twice as large, on its side, and elsewhere.
        let elsewhere = |[x, y]: [f64; 2]| [300.0 - 2.0 * y, 50.0 + 2.0 * x];
        let turn = Turn::upright(&slopes(), &landmarks(elsewhere)).unwrap();

        for at in [[0.0, 0.0], [111.0, 0.0], [56.0, 72.0]] {
            let (x, y) = (at[0] - turn.from[0], at[1] - turn.from[1]);
            let found = [
                turn.along * x - turn.across * y + turn.to[0],
                turn.across * x + turn.along * y + turn.to[1],
            ];
            for (found, expected) in found.into_iter().zip(elsewhere(at)) {
                assert!((found - expected).abs() < 1e-3, "{at:?}: {found}");
            }
        }
    }

    #[test]
    fn its_picture_is_red_green_and_blue_and_black_beyond_the_crop() {
        // One pixel of the crop to one of the picture, 20 to the left.
        let moved = landmarks(|[x, y]| [x - 20.0, y]);
        let picture = Turn::upright(&slopes(), &moved).unwrap().picture(&slopes());

        let at = |column: usize, row: usize| {
            [0, 1, 2].map(|channel| picture[(channel * SIDE + row) * SIDE + column])
        };
        assert_eq!(at(10, 60), [0.0, 0.0, 0.0]);
        for (found, expected) in at(80, 100).into_iter().zip([30.0, 50.0, 7.0]) {
            assert!((found - expected).abs() <= 1.0, "{found} is not {expected}");
        }
    }

    #[test]
    fn landmarks_in_one_place_say_nothing() {
        let nowhere = landmarks(|_| [50.0, 50.0]);

        assert!(Turn::upright(&slopes(), &nowhere).is_none());
    }
}
