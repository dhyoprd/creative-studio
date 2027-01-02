//! The Render Set and Render Set still Nodes: what the virtual camera of a Set
//! films, as a shaded guide and as hard-edge maps (depth, camera-space normals,
//! and per-Set-Piece IDs) (ADR-0024). See `docs/render-set-conventions.md` for
//! axes and encodings.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;

use studio_core::{
    ColorMeta, ColorRange, CostClass, DURATION_PARAM, DepthRange, ExecCtx, ExecError, Executor,
    FRAME_RATE_PARAM, FRAME_SIZE_PARAM, Format, Frame, MediaRef, Millionths, NodeTypeDescriptor,
    NodeTypeId, NodeVersion, ParamRange, ParamUnit, ParamValue, PixelFormat, PortDecl, PortType,
    RESOLUTION_PARAM, Rational, ResolutionChoice, ResolvedSet, Value, Values, YuvMatrix,
};
use studio_render::{FilmError, FilmPasses, RenderError, SetFilm};

/// The Set on its `set` input, filmed along its Camera Path for `duration` seconds at
/// `frame_rate`, as large as the primary Format unless a smaller `resolution` is
/// chosen. Outputs `guide`, `depth`, `normals`, and `ids`, rendering only the passes
/// a Run uses (or all four if the Run ends here).
pub const RENDER_SET: &str = "render_set";

/// One moment of the Set on its `set` input at `time` (0 s by default), at the
/// same sizes as Render Set, outputting `guide`, `depth`, `normals`, and `ids`
/// as lossless PNG images.
pub const RENDER_SET_STILL: &str = "render_set_still";

/// The moment in seconds filmed by [`RENDER_SET_STILL`].
const TIME_PARAM: &str = "time";

/// Pass port names shared by Render Set and Render Set still.
const PASS_GUIDE: &str = "guide";
const PASS_DEPTH: &str = "depth";
const PASS_NORMALS: &str = "normals";
const PASS_IDS: &str = "ids";

/// As long as what Image to video makes, unless somebody says otherwise.
const DEFAULT_SECONDS: i64 = 4;
/// The usual rate of films, and of the Models that take maps.
const DEFAULT_RATE: i64 = 24;
/// Upper bound in seconds for filming duration and still timestamps.
const MOST_SECONDS: i32 = 600;
const MOST_RATE: i32 = 120;
/// Share of the depth pass spent measuring the global inverse-depth range before
/// writing the normalised frames.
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
        // `guide` is declared first so that when Render Set is an Output Node,
        // the shaded picture is the Take's primary picture for playback and Timeline.
        outputs: pass_outputs(PortType::Video),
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

pub(crate) fn still_node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let params = [
        (TIME_PARAM, ParamValue::Rational(Rational::ZERO)),
        (
            RESOLUTION_PARAM,
            ParamValue::Resolution(ResolutionChoice::Auto),
        ),
    ];
    let ranges = [(
        TIME_PARAM,
        ParamRange::whole(ParamUnit::Seconds, 0, MOST_SECONDS),
    )];
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(RENDER_SET_STILL),
        version: NodeVersion::Native(1),
        inputs: vec![PortDecl::new("set", PortType::Set)],
        outputs: pass_outputs(PortType::Image),
        params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        ranges: ranges.map(|(name, range)| (name.to_owned(), range)).into(),
        ordered_params: Vec::new(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    };
    (descriptor, Arc::new(RenderSetStill))
}

fn pass_outputs(ty: PortType) -> Vec<PortDecl> {
    vec![
        PortDecl::new(PASS_GUIDE, ty),
        PortDecl::new(PASS_DEPTH, ty),
        PortDecl::new(PASS_NORMALS, ty),
        PortDecl::new(PASS_IDS, ty),
    ]
}

fn wanted_passes(ctx: &ExecCtx<'_>) -> FilmPasses {
    FilmPasses {
        guide: ctx.wants_output(PASS_GUIDE),
        depth: ctx.wants_output(PASS_DEPTH),
        normals: ctx.wants_output(PASS_NORMALS),
        ids: ctx.wants_output(PASS_IDS),
    }
}

fn open_film(
    ctx: &ExecCtx<'_>,
    inputs: &Values,
    node_name: &str,
) -> Result<(SetFilm, Format, FilmPasses), ExecError> {
    let set = inputs
        .get("set")
        .and_then(Value::as_set)
        .ok_or_else(|| missing(node_name, "Set"))?;
    let size = match ctx.param(FRAME_SIZE_PARAM) {
        Some(ParamValue::FrameSize(size)) => *size,
        _ => return Err(missing(node_name, FRAME_SIZE_PARAM)),
    };
    let passes = wanted_passes(ctx);
    validate_set_passes(set, passes)?;
    let film = SetFilm::open(
        set,
        size,
        passes,
        Some(ctx.media_reader()),
        |blob| ctx.file(blob),
        || !ctx.is_cancelled(),
    )
    .map_err(not_filmed)?;
    Ok((film, size, passes))
}

fn validate_set_passes(set: &ResolvedSet, passes: FilmPasses) -> Result<(), ExecError> {
    if set.set_pieces.is_empty() {
        if passes.depth || passes.normals || passes.ids {
            return Err(ExecError::failed(
                "the Set has no Set Pieces; add one to render depth, normals, or IDs",
            ));
        }
        if passes.guide && set.environment.is_none() {
            return Err(ExecError::failed(
                "the Set has no Set Pieces and no environment",
            ));
        }
    }
    Ok(())
}

fn rgb_frame(size: Format, pts: Rational, data: Vec<u8>) -> Frame {
    Frame {
        pts,
        width: size.width(),
        height: size.height(),
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data,
    }
}

fn pass_span(passes: FilmPasses) -> f32 {
    let total = [passes.guide, passes.depth, passes.normals, passes.ids]
        .into_iter()
        .filter(|&wanted| wanted)
        .count()
        .max(1) as f32;
    1.0 / total
}

/// Films a Set into whichever video passes are wanted.
struct RenderSet;

impl Executor for RenderSet {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let number = |name| match ctx.param(name) {
            Some(ParamValue::Rational(number)) => Ok(*number),
            _ => Err(missing(RENDER_SET, name)),
        };
        let rate = number(FRAME_RATE_PARAM)?;
        let frames = number(DURATION_PARAM)?.frames_at(rate);
        let (film, size, passes) = open_film(ctx, inputs, RENDER_SET)?;
        let shooting = Shooting {
            ctx,
            film,
            size,
            rate,
            frames: frames.ok_or_else(|| missing(RENDER_SET, "length"))?,
            told: Cell::new(0),
            pass_span: pass_span(passes),
        };
        let mut values = Values::new();
        let mut index = 0usize;
        if passes.guide {
            let video = shooting.rgb_pass(index, |film, pts| film.guide(pts))?;
            values.insert(PASS_GUIDE.to_owned(), Value::Media(video));
            index += 1;
        }
        if passes.depth {
            let video = shooting.depth(index)?;
            values.insert(PASS_DEPTH.to_owned(), Value::Media(video));
            index += 1;
        }
        if passes.normals {
            let video = shooting.rgb_pass(index, |film, pts| film.normals(pts))?;
            values.insert(PASS_NORMALS.to_owned(), Value::Media(video));
            index += 1;
        }
        if passes.ids {
            let video = shooting.rgb_pass(index, |film, pts| film.ids(pts))?;
            values.insert(PASS_IDS.to_owned(), Value::Media(video));
        }
        Ok(values)
    }
}

/// Films one moment of a Set into whichever still-image passes are wanted.
struct RenderSetStill;

impl Executor for RenderSetStill {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let time = match ctx.param(TIME_PARAM) {
            Some(ParamValue::Rational(time)) => *time,
            _ => return Err(missing(RENDER_SET_STILL, TIME_PARAM)),
        };
        let (film, size, passes) = open_film(ctx, inputs, RENDER_SET_STILL)?;
        let span = pass_span(passes);
        let mut values = Values::new();
        let mut done = 0usize;
        let mut render_pass = |name: &str,
                               draw: &dyn Fn(&SetFilm) -> Result<Vec<u8>, ExecError>|
         -> Result<(), ExecError> {
            if ctx.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let data = draw(&film)?;
            let image = ctx.make_still(rgb_frame(size, Rational::ZERO, data))?;
            values.insert(name.to_owned(), Value::Media(image));
            done += 1;
            ctx.progress((done as f32 * span).min(1.0));
            Ok(())
        };
        if passes.guide {
            render_pass(PASS_GUIDE, &|f| {
                f.guide(time).map_err(|e| not_filmed(e.into()))
            })?;
        }
        if passes.depth {
            render_pass(PASS_DEPTH, &|f| {
                let nearness = f.nearness(time).map_err(|e| not_filmed(e.into()))?;
                let range = DepthRange::of(&nearness)
                    .ok_or_else(|| ExecError::failed("the GPU gave no depth"))?;
                Ok(range.greys(&nearness))
            })?;
        }
        if passes.normals {
            render_pass(PASS_NORMALS, &|f| {
                f.normals(time).map_err(|e| not_filmed(e.into()))
            })?;
        }
        if passes.ids {
            render_pass(PASS_IDS, &|f| f.ids(time).map_err(|e| not_filmed(e.into())))?;
        }
        Ok(values)
    }
}

/// A Set while it is filmed as video.
struct Shooting<'a> {
    ctx: &'a ExecCtx<'a>,
    film: SetFilm,
    size: Format,
    rate: Rational,
    frames: u32,
    /// How much of it was last told to be done, in hundredths.
    told: Cell<u8>,
    /// Fraction of overall progress assigned to each rendered pass.
    pass_span: f32,
}

impl Shooting<'_> {
    /// Streams an RGB8 pass (`guide`, `normals`, or `ids`) frame by frame.
    fn rgb_pass(
        &self,
        pass_index: usize,
        draw: impl Fn(&SetFilm, Rational) -> Result<Vec<u8>, RenderError>,
    ) -> Result<MediaRef, ExecError> {
        let base = pass_index as f32 * self.pass_span;
        self.ctx.make_video(self.rate, self.frames, |number, pts| {
            let data = draw(&self.film, pts).map_err(|e| not_filmed(e.into()))?;
            self.report_progress(base + self.pass_span * self.share(number));
            Ok(rgb_frame(self.size, pts, data))
        })
    }

    /// Goes over depth twice, as only the whole says what is nearest. No Frame is kept
    /// in between, however long it is.
    fn depth(&self, pass_index: usize) -> Result<MediaRef, ExecError> {
        let base = pass_index as f32 * self.pass_span;
        let mut whole: Option<DepthRange> = None;
        for number in 0..self.frames {
            if self.ctx.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let time = self.time_of(number)?;
            let range = DepthRange::of(&self.nearness_at(time)?);
            let range = range.ok_or_else(|| ExecError::failed("the GPU gave no depth"))?;
            whole = Some(whole.map_or(range, |whole| whole.with(&range)));
            self.report_progress(base + self.pass_span * MEASURING * self.share(number));
        }
        let whole = whole.ok_or_else(|| missing(RENDER_SET, "Frames"))?;
        self.ctx.make_video(self.rate, self.frames, |number, pts| {
            let data = whole.greys(&self.nearness_at(pts)?);
            self.report_progress(
                base + self.pass_span * (MEASURING + (1.0 - MEASURING) * self.share(number)),
            );
            Ok(rgb_frame(self.size, pts, data))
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

fn missing(node: &str, what: &str) -> ExecError {
    ExecError::failed(format!("the {node} Node has no {what}"))
}

fn not_filmed(error: FilmError) -> ExecError {
    match error {
        FilmError::Cancelled => ExecError::Cancelled,
        FilmError::Render(RenderError::NoDevice { reason }) => ExecError::failed(format!(
            "rendering a Set needs a GPU, or a software adapter in its place, and this machine \
             has neither: {reason}"
        )),
        FilmError::Render(_) | FilmError::SetPiece { .. } | FilmError::Environment { .. } => {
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
