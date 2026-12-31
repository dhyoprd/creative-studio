//! What the face Capabilities find: where faces are, Frame by Frame, and the
//! numbers by which a face can be told from others.

use std::fmt;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::character::Crop;
use crate::positions::{Confidence, Point, millionths, share};
use crate::time::Rational;

/// Five places in a face, from which it can be turned upright. Right and left
/// are the person's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FaceLandmarks {
    pub right_eye: Point,
    pub left_eye: Point,
    pub nose: Point,
    pub right_mouth: Point,
    pub left_mouth: Point,
}

impl FaceLandmarks {
    /// In the order of the fields.
    pub fn points(&self) -> [Point; 5] {
        [
            self.right_eye,
            self.left_eye,
            self.nose,
            self.right_mouth,
            self.left_mouth,
        ]
    }
}

impl FaceLandmarks {
    /// The same places in the `crop` of a picture this wide and high.
    pub(crate) fn within(&self, crop: Crop, (width, height): (u32, u32)) -> FaceLandmarks {
        let along = |at: f32, all: u32, from: u32, len: u32| {
            (at * all as f32 - from as f32) / (len.max(1) as f32)
        };
        let points = self.points().map(|point| {
            let x = along(point.x.share(), width, crop.x, crop.width);
            let y = along(point.y.share(), height, crop.y, crop.height);
            Point::new(x, y).expect("a finite number of pixels")
        });
        points.into()
    }
}

impl From<[Point; 5]> for FaceLandmarks {
    /// From [`FaceLandmarks::points`].
    fn from([right_eye, left_eye, nose, right_mouth, left_mouth]: [Point; 5]) -> FaceLandmarks {
        FaceLandmarks {
            right_eye,
            left_eye,
            nose,
            right_mouth,
            left_mouth,
        }
    }
}

/// One face in one Frame. It says where a face is and not whose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Face {
    /// The corners of the box around it. They are outside the Frame if the
    /// face is partly.
    pub top_left: Point,
    pub bottom_right: Point,
    pub landmarks: FaceLandmarks,
    pub confidence: Confidence,
}

/// The faces in one Frame, the surest first. None if it shows none.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FacesInFrame {
    /// When the Frame starts showing, in seconds from the media's first one.
    pub pts: Rational,
    pub faces: Vec<Face>,
}

/// The faces of an image or a video: one entry for each of its Frames, in
/// order. An image has one, at 0. Its size is bounded, and it is cheap to
/// clone.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Faces(Arc<[FacesInFrame]>);

impl Faces {
    /// The most Frames it holds: over half an hour at 30 a second.
    pub const MOST_FRAMES: usize = 60_000;
    /// The most faces it holds of one Frame.
    pub const MOST_IN_FRAME: usize = 32;

    /// `None` if there are more Frames, or more faces in one, than it holds.
    pub fn new(frames: Vec<FacesInFrame>) -> Option<Faces> {
        let fits = frames.len() <= Self::MOST_FRAMES
            && frames.iter().all(|f| f.faces.len() <= Self::MOST_IN_FRAME);
        fits.then(|| Faces(frames.into()))
    }

    pub fn frames(&self) -> &[FacesInFrame] {
        &self.0
    }
}

/// Only how much it holds, as it can fill a log.
impl fmt::Debug for Faces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let faces: usize = self.0.iter().map(|frame| frame.faces.len()).sum();
        write!(f, "Faces({faces} in {} Frames)", self.0.len())
    }
}

impl Serialize for Faces {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Faces {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Faces, D::Error> {
        let frames = Vec::deserialize(deserializer)?;
        Faces::new(frames).ok_or_else(|| serde::de::Error::custom("too many Frames or faces"))
    }
}

/// A face as a direction in a space where those of one person point much the
/// same way: a vector of length 1, in millionths. Only two by the same Model
/// can be compared.
///
/// It can identify a person, so it is biometric data. It is made and stays on
/// this machine, in the memory of the project it was made for: the cache
/// writes it to no disk, and its Provider forgets it. Nothing shows its
/// numbers, `Debug` included.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FaceEmbedding(Arc<[i32]>);

impl FaceEmbedding {
    /// The most numbers it holds. The Models there are give 128 to 512.
    pub const MOST: usize = 4096;

    /// The direction of `vector`, of any length. `None` if it has none, or has
    /// too many numbers.
    pub fn new(vector: &[f32]) -> Option<FaceEmbedding> {
        if vector.len() > Self::MOST {
            return None;
        }
        let squares = vector.iter().map(|&number| f64::from(number).powi(2));
        let length = squares.sum::<f64>().sqrt();
        if !length.is_normal() {
            return None;
        }
        let unit = vector.iter().map(|&n| (f64::from(n) / length) as f32);
        unit.map(millionths).collect::<Option<_>>().map(Self)
    }

    /// The average direction of `embeddings`, all by the same Model. `None` if
    /// there are none, or they point nowhere together.
    pub(crate) fn mean(embeddings: &[FaceEmbedding]) -> Option<FaceEmbedding> {
        let mut sum = vec![0.0; embeddings.first()?.0.len()];
        for embedding in embeddings {
            for (sum, number) in sum.iter_mut().zip(embedding.numbers()) {
                *sum += number;
            }
        }
        FaceEmbedding::new(&sum)
    }

    /// Its numbers, each from -1 to 1.
    pub fn numbers(&self) -> impl ExactSizeIterator<Item = f32> {
        self.0.iter().map(|&number| share(number))
    }
}

impl FaceEmbedding {
    /// How alike this face and `other` are, by the same Model.
    pub fn similarity(&self, other: &FaceEmbedding) -> Similarity {
        let products = self.numbers().zip(other.numbers());
        let cosine: f64 = products.map(|(a, b)| f64::from(a) * f64::from(b)).sum();
        Similarity::new(cosine as f32).unwrap_or(Similarity(0))
    }
}

/// How alike two faces are to a Model: the cosine of the angle between their
/// embeddings, in millionths, from -1,000,000 to 1,000,000. It says nothing of
/// whose they are.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i32", into = "i32")]
pub struct Similarity(#[schemars(range(min = -1_000_000, max = 1_000_000))] i32);

impl Similarity {
    /// From -1 to 1, or the nearest to it. `None` if it is no number.
    pub fn new(cosine: f32) -> Option<Similarity> {
        millionths(cosine.clamp(-1.0, 1.0)).map(Similarity)
    }

    /// In millionths. `None` if that is out of range.
    pub const fn from_millionths(millionths: i32) -> Option<Similarity> {
        match millionths {
            -1_000_000..=1_000_000 => Some(Similarity(millionths)),
            _ => None,
        }
    }

    pub fn millionths(self) -> i32 {
        self.0
    }

    /// From -1 to 1.
    pub fn cosine(self) -> f32 {
        share(self.0)
    }
}

impl TryFrom<i32> for Similarity {
    type Error = String;

    fn try_from(millionths: i32) -> Result<Similarity, String> {
        Similarity::from_millionths(millionths)
            .ok_or_else(|| format!("{millionths} millionths is no cosine"))
    }
}

impl From<Similarity> for i32 {
    fn from(similarity: Similarity) -> i32 {
        similarity.0
    }
}

/// How alike two faces are to an embedding Model if they are one person's. It
/// is about how to read what the Model says, and not part of that: what is
/// remembered stays right when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SamePerson {
    /// From here on they more likely are than not.
    pub likely: Similarity,
    /// From here on there is no doubt.
    pub sure: Similarity,
}

impl fmt::Debug for FaceEmbedding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FaceEmbedding({} numbers)", self.0.len())
    }
}

impl Serialize for FaceEmbedding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FaceEmbedding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<FaceEmbedding, D::Error> {
        let numbers = Vec::<i32>::deserialize(deserializer)?;
        let squares = numbers.iter().map(|&n| f64::from(share(n)).powi(2));
        let length = squares.sum::<f64>().sqrt();
        // Each was rounded, so together they are only almost of length 1.
        if numbers.len() > Self::MOST || (length - 1.0).abs() > 1e-3 {
            return Err(serde::de::Error::custom("it is no vector of length 1"));
        }
        Ok(FaceEmbedding(numbers.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Face {
        let point = |x, y| Point::new(x, y).unwrap();
        Face {
            top_left: point(-0.05, 0.25),
            bottom_right: point(0.2, 0.5),
            landmarks: FaceLandmarks {
                right_eye: point(0.05, 0.3),
                left_eye: point(0.15, 0.3),
                nose: point(0.1, 0.4),
                right_mouth: point(0.06, 0.45),
                left_mouth: point(0.14, 0.45),
            },
            confidence: Confidence::new(0.924_927).unwrap(),
        }
    }

    fn frame(pts: Rational, faces: Vec<Face>) -> FacesInFrame {
        FacesInFrame { pts, faces }
    }

    #[test]
    fn faces_are_written_by_frame_in_whole_millionths() {
        let second = Rational::new(1, 24).unwrap();
        let faces = Faces::new(vec![
            frame(Rational::ZERO, vec![face()]),
            frame(second, vec![]),
        ])
        .unwrap();

        let json = serde_json::to_string(&faces).unwrap();

        assert_eq!(
            json,
            concat!(
                r#"[{"pts":{"num":0,"den":1},"faces":[{"top_left":[-50000,250000],"#,
                r#""bottom_right":[200000,500000],"landmarks":{"right_eye":[50000,300000],"#,
                r#""left_eye":[150000,300000],"nose":[100000,400000],"#,
                r#""right_mouth":[60000,450000],"left_mouth":[140000,450000]},"#,
                r#""confidence":924927}]},{"pts":{"num":1,"den":24},"faces":[]}]"#
            )
        );
        assert_eq!(serde_json::from_str::<Faces>(&json).unwrap(), faces);
        assert_eq!(format!("{faces:?}"), "Faces(1 in 2 Frames)");
    }

    #[test]
    fn faces_hold_only_so_many() {
        let crowd = |faces| frame(Rational::ZERO, vec![face(); faces]);
        let long = |frames| vec![crowd(0); frames];

        assert!(Faces::new(vec![crowd(Faces::MOST_IN_FRAME)]).is_some());
        assert!(Faces::new(vec![crowd(Faces::MOST_IN_FRAME + 1)]).is_none());
        assert!(Faces::new(long(Faces::MOST_FRAMES)).is_some());
        assert!(Faces::new(long(Faces::MOST_FRAMES + 1)).is_none());
        let stored = serde_json::to_string(&[crowd(Faces::MOST_IN_FRAME + 1)]).unwrap();
        assert!(serde_json::from_str::<Faces>(&stored).is_err());
    }

    #[test]
    fn an_embedding_is_a_direction_however_long_its_vector_was() {
        let embedding = FaceEmbedding::new(&[3.0, 0.0, -4.0]).unwrap();

        assert_eq!(FaceEmbedding::new(&[0.3, 0.0, -0.4]).unwrap(), embedding);
        assert_eq!(embedding.numbers().collect::<Vec<_>>(), [0.6, 0.0, -0.8]);
        let json = serde_json::to_string(&embedding).unwrap();
        assert_eq!(json, "[600000,0,-800000]");
        assert_eq!(
            serde_json::from_str::<FaceEmbedding>(&json).unwrap(),
            embedding
        );
    }

    #[test]
    fn what_has_no_direction_is_no_embedding() {
        for vector in [&[][..], &[0.0, 0.0], &[1.0, f32::NAN], &[f32::INFINITY]] {
            assert_eq!(FaceEmbedding::new(vector), None, "{vector:?}");
        }
        assert_eq!(FaceEmbedding::new(&[1.0; FaceEmbedding::MOST + 1]), None);
        for stored in ["[]", "[0,0]", "[600000,0]", "[1500000]", "[2147483647]"] {
            assert!(serde_json::from_str::<FaceEmbedding>(stored).is_err());
        }
        // The longest there is still has length 1 once each number is rounded.
        let longest = FaceEmbedding::new(&[1.0; FaceEmbedding::MOST]).unwrap();
        let json = serde_json::to_string(&longest).unwrap();
        assert_eq!(
            serde_json::from_str::<FaceEmbedding>(&json).unwrap(),
            longest
        );
    }

    #[test]
    fn debug_shows_no_number_of_an_embedding() {
        let embedding = FaceEmbedding::new(&[0.6, 0.8]).unwrap();

        assert_eq!(format!("{embedding:?}"), "FaceEmbedding(2 numbers)");
        assert_eq!(format!("{embedding:#?}"), "FaceEmbedding(2 numbers)");
    }
}
