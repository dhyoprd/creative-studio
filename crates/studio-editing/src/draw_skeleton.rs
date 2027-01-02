//! The Draw Skeleton Node: draws a Pose Track as a DWPose skeleton on black,
//! matching the size, Frames and times of its `media` input (ADR-0038).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    ColorMeta, ColorRange, Confidence, CostClass, ExecCtx, ExecError, Executor, Frame,
    FrameRequest, MediaSpec, Millionths, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue,
    PixelFormat, PortDecl, PortType, Rational, Value, Values, YuvMatrix,
};

use crate::skeleton::{SkeletonStyle, draw_frame};

/// Draws `poses` as a DWPose skeleton on black in the size, Frames and times
/// of `media`, on its `pose` output.
pub const DRAW_SKELETON: &str = "draw_skeleton";

const BODY: &str = "body";
const HANDS: &str = "hands";
const FACE: &str = "face";
const CONFIDENCE: &str = "confidence";

/// Maximum difference between a Pose Track frame's `pts` and the media frame's
/// `pts` allowed for container timestamp rounding (1 ms).
fn rounding_tolerance() -> Rational {
    Rational::new(1, 1000).expect("non-zero denominator")
}

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let confidence = Millionths::from_millionths(SkeletonStyle::DEFAULT_CONFIDENCE_MILLIONTHS)
        .expect("0.3 fits in Millionths");
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(DRAW_SKELETON),
        version: NodeVersion::Native(1),
        inputs: vec![
            PortDecl::new("poses", PortType::PoseTrack),
            PortDecl::new("media", PortType::Frames),
        ],
        // Compile types it as the image or video `media` is, so it plugs straight
        // into `pose` on Image to video and Text to image.
        outputs: vec![PortDecl::new("pose", PortType::Frames)],
        params: BTreeMap::from([
            (BODY.to_owned(), ParamValue::Bool(true)),
            (HANDS.to_owned(), ParamValue::Bool(true)),
            (FACE.to_owned(), ParamValue::Bool(true)),
            (CONFIDENCE.to_owned(), ParamValue::Number(confidence)),
        ]),
        added_params: BTreeSet::new(),
        ordered_params: Vec::new(),
        ranges: BTreeMap::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    };
    (descriptor, Arc::new(DrawSkeleton))
}

struct DrawSkeleton;

impl Executor for DrawSkeleton {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let Some(Value::PoseTrack(poses)) = inputs.get("poses") else {
            return Err(ExecError::failed("Draw Skeleton has no poses"));
        };
        let media = inputs
            .get("media")
            .and_then(Value::as_media)
            .ok_or_else(|| ExecError::failed("Draw Skeleton has no media"))?;
        let style = read_style(ctx)?;
        let pose_frames = poses.frames();
        check_frame_count(&media.spec, pose_frames.len())?;

        let tolerance = rounding_tolerance();
        let mut index = 0usize;
        let drawn = ctx.map_frames(media, FrameRequest::new(PixelFormat::Rgb8), |frame| {
            let Some(pose_frame) = pose_frames.get(index) else {
                return Err(ExecError::failed(format!(
                    "the Pose Track has {} Frames, fewer than the media",
                    pose_frames.len()
                )));
            };
            check_frame_time(index, pose_frame.pts, frame.pts, tolerance)?;
            index += 1;
            let data = draw_frame(frame.width, frame.height, &pose_frame.people, style);
            Ok(Frame {
                color: ColorMeta {
                    matrix: YuvMatrix::Bt709,
                    range: ColorRange::Full,
                },
                data,
                ..frame
            })
        })?;
        if index != pose_frames.len() {
            return Err(ExecError::failed(format!(
                "the Pose Track has {} Frames, while the media has {index}",
                pose_frames.len()
            )));
        }
        Ok(Values::from([("pose".to_owned(), Value::Media(drawn))]))
    }
}

fn read_style(ctx: &ExecCtx<'_>) -> Result<SkeletonStyle, ExecError> {
    let flag = |name: &str| match ctx.param(name) {
        Some(ParamValue::Bool(on)) => Ok(*on),
        _ => Err(ExecError::failed(format!("Draw Skeleton has no {name}"))),
    };
    let min_confidence = match ctx.param(CONFIDENCE) {
        Some(ParamValue::Number(value)) => {
            let raw = i32::try_from(value.millionths())
                .ok()
                .and_then(Confidence::from_millionths);
            raw.ok_or_else(|| ExecError::failed("confidence must be between 0 and 1"))?
        }
        _ => return Err(ExecError::failed("Draw Skeleton has no confidence")),
    };
    Ok(SkeletonStyle {
        body: flag(BODY)?,
        hands: flag(HANDS)?,
        face: flag(FACE)?,
        min_confidence,
    })
}

fn check_frame_count(spec: &MediaSpec, pose_count: usize) -> Result<(), ExecError> {
    if pose_count == 0 {
        return Err(ExecError::failed("the Pose Track has no Frames"));
    }
    match spec {
        MediaSpec::Image(_) if pose_count != 1 => Err(ExecError::failed(format!(
            "the Pose Track has {pose_count} Frames, while the still has 1"
        ))),
        MediaSpec::Video(video) if video.frames > 0 && video.frames != pose_count as u64 => {
            Err(ExecError::failed(format!(
                "the Pose Track has {pose_count} Frames, while the video has {}",
                video.frames
            )))
        }
        MediaSpec::Audio(_) => Err(ExecError::failed("audio has no Frames")),
        MediaSpec::Mesh(_) | MediaSpec::Splat(_) => {
            Err(ExecError::failed("3D media has no Frames"))
        }
        _ => Ok(()),
    }
}

fn check_frame_time(
    index: usize,
    pose_pts: Rational,
    media_pts: Rational,
    tolerance: Rational,
) -> Result<(), ExecError> {
    let diff = if pose_pts >= media_pts {
        pose_pts.checked_sub(media_pts)
    } else {
        media_pts.checked_sub(pose_pts)
    };
    let fits = diff.is_some_and(|delta| delta <= tolerance);
    if !fits {
        return Err(ExecError::failed(format!(
            "the Pose Track does not fit the media in time at Frame {index}: poses at {pose_pts} s, media at {media_pts} s"
        )));
    }
    Ok(())
}
