//! What pose estimation finds: how the people in a picture hold themselves,
//! Frame by Frame.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::positions::{Confidence, Coordinate, Point};
use crate::time::Rational;

/// One place on a body, and how sure the Model is of it. It says where the
/// place would be even if it is hidden, with little confidence. It is written
/// as `[x, y, confidence]`, as there are very many of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    from = "(Coordinate, Coordinate, Confidence)",
    into = "(Coordinate, Coordinate, Confidence)"
)]
pub struct Keypoint {
    pub at: Point,
    pub confidence: Confidence,
}

impl From<(Coordinate, Coordinate, Confidence)> for Keypoint {
    fn from((x, y, confidence): (Coordinate, Coordinate, Confidence)) -> Keypoint {
        Keypoint {
            at: Point { x, y },
            confidence,
        }
    }
}

impl From<Keypoint> for (Coordinate, Coordinate, Confidence) {
    fn from(keypoint: Keypoint) -> (Coordinate, Coordinate, Confidence) {
        (keypoint.at.x, keypoint.at.y, keypoint.confidence)
    }
}

/// How one person holds themselves: the keypoints of COCO-WholeBody, in its
/// order. Left and right are the person's own.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Parts", into = "Parts")]
pub struct Pose(Box<[Keypoint]>);

impl Pose {
    /// How many keypoints a person has.
    pub const KEYPOINTS: usize = 133;

    const BODY: Range<usize> = 0..17;
    const FEET: Range<usize> = 17..23;
    const FACE: Range<usize> = 23..91;
    const LEFT_HAND: Range<usize> = 91..112;
    const RIGHT_HAND: Range<usize> = 112..Self::KEYPOINTS;

    /// From every keypoint in order: body, feet, face, left hand, right hand.
    pub fn new(keypoints: [Keypoint; Self::KEYPOINTS]) -> Pose {
        Pose(Box::new(keypoints))
    }

    /// Nose; then left and right of each: eye, ear, shoulder, elbow, wrist,
    /// hip, knee and ankle.
    pub fn body(&self) -> &[Keypoint] {
        &self.0[Self::BODY]
    }

    /// Big toe, small toe and heel of the left foot, then of the right one.
    pub fn feet(&self) -> &[Keypoint] {
        &self.0[Self::FEET]
    }

    /// The 68 places on a face that the 300-W challenge marks.
    pub fn face(&self) -> &[Keypoint] {
        &self.0[Self::FACE]
    }

    /// The wrist; then thumb, forefinger, middle, ring and little finger, four
    /// places each, from the palm to the tip.
    pub fn left_hand(&self) -> &[Keypoint] {
        &self.0[Self::LEFT_HAND]
    }

    /// As [`Pose::left_hand`].
    pub fn right_hand(&self) -> &[Keypoint] {
        &self.0[Self::RIGHT_HAND]
    }
}

/// Only that it is one, as its numbers fill a page.
impl fmt::Debug for Pose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pose({} keypoints)", self.0.len())
    }
}

/// How a [`Pose`] is written.
#[derive(Serialize, Deserialize)]
struct Parts {
    body: Vec<Keypoint>,
    feet: Vec<Keypoint>,
    face: Vec<Keypoint>,
    left_hand: Vec<Keypoint>,
    right_hand: Vec<Keypoint>,
}

impl From<Pose> for Parts {
    fn from(pose: Pose) -> Parts {
        Parts {
            body: pose.body().to_vec(),
            feet: pose.feet().to_vec(),
            face: pose.face().to_vec(),
            left_hand: pose.left_hand().to_vec(),
            right_hand: pose.right_hand().to_vec(),
        }
    }
}

impl TryFrom<Parts> for Pose {
    type Error = String;

    fn try_from(parts: Parts) -> Result<Pose, String> {
        let parts = [
            ("body", Self::BODY, parts.body),
            ("feet", Self::FEET, parts.feet),
            ("face", Self::FACE, parts.face),
            ("left_hand", Self::LEFT_HAND, parts.left_hand),
            ("right_hand", Self::RIGHT_HAND, parts.right_hand),
        ];
        let mut keypoints = Vec::with_capacity(Self::KEYPOINTS);
        for (name, places, part) in parts {
            if part.len() != places.len() {
                let (found, wanted) = (part.len(), places.len());
                return Err(format!("{name} has {found} keypoints instead of {wanted}"));
            }
            keypoints.extend(part);
        }
        Ok(Pose(keypoints.into()))
    }
}

/// The people in one Frame, the surest found first.
///
/// None if the Model finds nobody. DWPose's own code takes the whole Frame for
/// a person then, and gives a pose of what may be an empty room.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PosesInFrame {
    /// When the Frame starts showing, in seconds from the media's first one.
    pub pts: Rational,
    pub people: Vec<Pose>,
}

/// A Pose Track: the people of an image or a video, one entry for each of its
/// Frames, in order. An image has one, at 0. Nothing says which person of one
/// Frame is which of the next. Its size is bounded, and it is cheap to clone.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PoseTrack(Arc<[PosesInFrame]>);

impl PoseTrack {
    /// The most Frames it holds: two minutes at 30 a second. Each pose takes 3
    /// kB in the cache, where every compile reads the track again.
    pub const MOST_FRAMES: usize = 3_600;
    /// The most people it holds of one Frame.
    pub const MOST_IN_FRAME: usize = 10;

    /// `None` if there are more Frames, or more people in one, than it holds.
    pub fn new(frames: Vec<PosesInFrame>) -> Option<PoseTrack> {
        let fits = frames.len() <= Self::MOST_FRAMES
            && frames.iter().all(|f| f.people.len() <= Self::MOST_IN_FRAME);
        fits.then(|| PoseTrack(frames.into()))
    }

    pub fn frames(&self) -> &[PosesInFrame] {
        &self.0
    }
}

/// Only how much it holds, as it can fill a log.
impl fmt::Debug for PoseTrack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let poses: usize = self.0.iter().map(|frame| frame.people.len()).sum();
        write!(f, "PoseTrack({poses} poses in {} Frames)", self.0.len())
    }
}

impl Serialize for PoseTrack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PoseTrack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<PoseTrack, D::Error> {
        let frames = Vec::deserialize(deserializer)?;
        PoseTrack::new(frames).ok_or_else(|| serde::de::Error::custom("too many Frames or people"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Someone whose every keypoint is another one.
    fn someone() -> Pose {
        Pose::new(std::array::from_fn(|index| {
            let share = index as f32 / 1000.0;
            Keypoint {
                at: Point::new(share, -share).unwrap(),
                confidence: Confidence::new(share).unwrap(),
            }
        }))
    }

    fn frame(people: Vec<Pose>) -> PosesInFrame {
        let pts = Rational::ZERO;
        PosesInFrame { pts, people }
    }

    #[test]
    fn a_pose_has_its_parts_in_the_order_of_the_dataset() {
        let pose = someone();
        let first = |part: &[Keypoint]| part[0].confidence.millionths() / 1000;

        let parts = [
            pose.body(),
            pose.feet(),
            pose.face(),
            pose.left_hand(),
            pose.right_hand(),
        ];

        assert_eq!(parts.map(<[_]>::len), [17, 6, 68, 21, 21]);
        assert_eq!(parts.map(first), [0, 17, 23, 91, 112]);
    }

    #[test]
    fn a_pose_track_is_written_by_frame_and_part_and_reads_back_the_same() {
        let track = PoseTrack::new(vec![frame(vec![someone()]), frame(vec![])]).unwrap();

        let json = serde_json::to_string(&track).unwrap();

        let start = r#"[{"pts":{"num":0,"den":1},"people":[{"body":[[0,0,0],[1000,-1000,1000],"#;
        assert!(json.starts_with(start), "{json}");
        assert!(json.contains(r#""right_hand":[[112000,-112000,112000],"#));
        assert!(json.ends_with(r#"{"pts":{"num":0,"den":1},"people":[]}]"#));
        assert_eq!(serde_json::from_str::<PoseTrack>(&json).unwrap(), track);
        assert_eq!(format!("{track:?}"), "PoseTrack(1 poses in 2 Frames)");
        assert_eq!(format!("{:?}", someone()), "Pose(133 keypoints)");
    }

    #[test]
    fn a_pose_with_a_part_too_short_or_too_long_is_none() {
        let written = serde_json::to_value(someone()).unwrap();
        for part in ["body", "feet", "face", "left_hand", "right_hand"] {
            let (mut short, mut long) = (written.clone(), written.clone());
            short[part].as_array_mut().unwrap().pop();
            long[part].as_array_mut().unwrap().push([0, 0, 0].into());
            for wrong in [short, long] {
                let error = serde_json::from_value::<Pose>(wrong).unwrap_err();
                assert!(error.to_string().starts_with(part), "{error}");
            }
        }
    }

    #[test]
    fn a_pose_track_holds_only_so_much() {
        let crowd = |people| frame(vec![someone(); people]);
        let long = |frames| vec![crowd(0); frames];

        assert!(PoseTrack::new(vec![crowd(PoseTrack::MOST_IN_FRAME)]).is_some());
        assert!(PoseTrack::new(vec![crowd(PoseTrack::MOST_IN_FRAME + 1)]).is_none());
        assert!(PoseTrack::new(long(PoseTrack::MOST_FRAMES)).is_some());
        assert!(PoseTrack::new(long(PoseTrack::MOST_FRAMES + 1)).is_none());
        let stored = serde_json::to_string(&[crowd(PoseTrack::MOST_IN_FRAME + 1)]).unwrap();
        assert!(serde_json::from_str::<PoseTrack>(&stored).is_err());
    }
}
