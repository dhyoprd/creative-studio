//! The Render Set Node: what the virtual camera of a Set films, as maps that steer a
//! video (ADR-0024).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;

use studio_core::{
    ColorMeta, ColorRange, CostClass, DURATION_PARAM, DepthRange, ExecCtx, ExecError, Executor,
    FRAME_RATE_PARAM, FRAME_SIZE_PARAM, Format, Frame, Millionths, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, ParamRange, ParamUnit, ParamValue, PixelFormat, PortDecl, PortType,
    RESOLUTION_PARAM, Rational, ResolutionChoice, Value, Values, YuvMatrix,
};
use studio_render::{FilmError, RenderError, SetFilm};

/// The Set on its `set` input, filmed along its Camera Path for `duration` seconds at
/// `frame_rate`, as large as the primary Format unless a smaller `resolution` is
/// chosen. Its `depth` output is as the Depth map Node's: brighter where things are
/// nearer, and black where nothing is.
pub const RENDER_SET: &str = "render_set";

/// As long as what Image to video makes, unless somebody says otherwise.
const DEFAULT_SECONDS: i64 = 4;
/// The usual rate of films, and of the Models that take maps.
const DEFAULT_RATE: i64 = 24;
/// The longest that is filmed in one go, in seconds.
const MOST_SECONDS: i32 = 600;
const MOST_RATE: i32 = 120;
/// How much of the progress measuring how near everything is counts for. Writing the
/// map, for which it is all drawn again, takes the rest.
const MEASURING: f32 = 0.3;

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let whole = |number| ParamValue::Rational(Rational::whole(number));
    let params = [
        (DURATION_PARAM, whole(DEFAULT_SECONDS)),
        (FRAME_RATE_PARAM, whole(DEFAULT_RATE)),
        (
            RESOLUTION_PARAM,
            ParamValue::Resolution(ResolutionChoice::Auto),
        ),
    ];
    let seconds = ParamRange {
        // So that there is at least one Frame, whatever the rate.
        min: Millionths::new(0.1).expect("a tenth is a number"),
        ..ParamRange::whole(ParamUnit::Seconds, 0, MOST_SECONDS)
    };
    let ranges = [
        (DURATION_PARAM, seconds),
        (
            FRAME_RATE_PARAM,
            ParamRange::whole(ParamUnit::FramesPerSecond, 1, MOST_RATE),
        ),
    ];
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(RENDER_SET),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("set", PortType::Set)],
        outputs: vec![PortDecl::new("depth", PortType::Video)],
        params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        ranges: ranges.map(|(name, range)| (name.to_owned(), range)).into(),
        ordered_params: Vec::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    };
    (descriptor, Arc::new(RenderSet))
}

/// Films a Set.
struct RenderSet;

impl Executor for RenderSet {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let set = inputs.get("set").and_then(Value::as_set);
        let set = set.ok_or_else(|| missing("Set"))?;
        let number = |name| match ctx.param(name) {
            Some(ParamValue::Rational(number)) => Ok(*number),
            _ => Err(missing(name)),
        };
        let size = match ctx.param(FRAME_SIZE_PARAM) {
            Some(ParamValue::FrameSize(size)) => *size,
            _ => return Err(missing(FRAME_SIZE_PARAM)),
        };
        let rate = number(FRAME_RATE_PARAM)?;
        let frames = number(DURATION_PARAM)?.frames_at(rate);
        let shooting = Shooting {
            ctx,
            film: SetFilm::open(set, size, |blob| ctx.file(blob), || !ctx.is_cancelled())
                .map_err(not_filmed)?,
            size,
            rate,
            frames: frames.ok_or_else(|| missing("length"))?,
            told: Cell::new(0),
        };
        let depth = Value::Media(shooting.depth()?);
        Ok(Values::from([("depth".to_owned(), depth)]))
    }
}

/// A Set while it is filmed.
struct Shooting<'a> {
    ctx: &'a ExecCtx<'a>,
    film: SetFilm,
    size: Format,
    rate: Rational,
    frames: u32,
    /// How much of it was last told to be done, in hundredths.
    told: Cell<u8>,
}

impl Shooting<'_> {
    /// Goes over it twice, as only the whole says what is nearest. No Frame is kept in
    /// between, however long it is.
    fn depth(&self) -> Result<studio_core::MediaRef, ExecError> {
        let mut whole: Option<DepthRange> = None;
        for number in 0..self.frames {
            if self.ctx.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let time = self.time_of(number)?;
            let range = DepthRange::of(&self.nearness_at(time)?);
            let range = range.ok_or_else(|| ExecError::failed("the GPU gave no depth"))?;
            whole = Some(whole.map_or(range, |whole| whole.with(&range)));
            self.report_progress(MEASURING * self.share(number));
        }
        let whole = whole.ok_or_else(|| missing("Frames"))?;
        self.ctx.make_video(self.rate, self.frames, |number, pts| {
            let data = whole.greys(&self.nearness_at(pts)?);
            self.report_progress(MEASURING + (1.0 - MEASURING) * self.share(number));
            Ok(Frame {
                pts,
                width: self.size.width(),
                height: self.size.height(),
                format: PixelFormat::Rgb8,
                color: ColorMeta {
                    matrix: YuvMatrix::Bt709,
                    range: ColorRange::Full,
                },
                data,
            })
        })
    }

    fn time_of(&self, number: u32) -> Result<Rational, ExecError> {
        self.rate
            .recip()
            .and_then(|frame| frame.checked_mul(Rational::whole(number.into())))
            .ok_or_else(|| ExecError::failed("the video is too long"))
    }

    fn nearness_at(&self, time: Rational) -> Result<Vec<f32>, ExecError> {
        self.film
            .nearness(time)
            .map_err(|error| not_filmed(error.into()))
    }

    /// How much of the Frames are done once that with this `number` is.
    fn share(&self, number: u32) -> f32 {
        (number + 1) as f32 / self.frames as f32
    }

    /// Tells how much is done, from 0 to 1, whenever that is a hundredth more.
    fn report_progress(&self, share: f32) {
        let hundredths = (share * 100.0) as u8;
        if hundredths > self.told.get() {
            self.told.set(hundredths);
            self.ctx.progress(f32::from(hundredths) / 100.0);
        }
    }
}

fn missing(what: &str) -> ExecError {
    ExecError::failed(format!("the {RENDER_SET} Node has no {what}"))
}

fn not_filmed(error: FilmError) -> ExecError {
    match error {
        FilmError::Cancelled => ExecError::Cancelled,
        FilmError::Render(RenderError::NoDevice { reason }) => ExecError::failed(format!(
            "rendering a Set needs a GPU, or a software adapter in its place, and this machine \
             has neither: {reason}"
        )),
        FilmError::Render(_) | FilmError::SetPiece { .. } => {
            ExecError::failed(format!("cannot render the Set: {error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_adapter_explains_need_for_gpu_or_software_adapter() {
        let err = not_filmed(FilmError::Render(RenderError::NoDevice {
            reason: "no adapter".to_owned(),
        }));
        let msg = err.to_string();
        assert!(
            msg.contains("GPU") && msg.contains("software adapter"),
            "{msg}"
        );
        assert!(msg.contains("no adapter"), "{msg}");
    }
}
