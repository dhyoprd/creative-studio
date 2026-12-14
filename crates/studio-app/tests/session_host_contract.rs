//! The `SessionHost::export` contract suite (ADR-0015, ADR-0018): what every
//! host must render, checked through the core trait alone, with plans built
//! by hand over media whose frames say which they are. Each check is a
//! function over any `&dyn SessionHost`; `contract_suite!` runs them all
//! against one.
//!
//! The media is `studio-media`'s VP9 counter fixture: 64x48 at 24 fps, 24
//! frames of flat grey with luma `16 + 7 * index`.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_app::AppConfig;
use studio_core::{
    ExportCodec, ExportControl, ExportError, ExportPlan, ExportSettings, Format, Frame,
    FrameRequest, MediaReader, MediaSpec, PixelFormat, PlannedClip, Rational, SessionHost,
};
use studio_media::{Decoding, Reader};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

fn counter() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/counter-vp9.webm")
}

/// A Clip showing the counter from frame `from`, over Timeline frames
/// `start` up to `end`.
fn clip(start: i64, end: i64, from: i64) -> PlannedClip {
    PlannedClip {
        file: counter(),
        start: r(start, 24),
        end: r(end, 24),
        in_point: r(from, 24),
    }
}

/// Timeline frames `first_frame..first_frame + frames` of `clips`, to `path`.
fn plan(path: &Path, first_frame: u64, frames: u64, clips: Vec<PlannedClip>) -> ExportPlan {
    ExportPlan {
        settings: ExportSettings {
            codec: ExportCodec::Vp9,
            path: path.to_owned(),
            range: None,
        },
        frame_rate: r(24, 1),
        format: Format::new(WIDTH, HEIGHT).unwrap(),
        first_frame,
        frames,
        clips,
    }
}

/// When the client of a [`Control`] cancels.
#[derive(Clone, Copy, PartialEq)]
enum CancelAt {
    Never,
    /// Once this many frames are rendered.
    Frame(u64),
    /// After the last frame, before the file is put at its path.
    Commit,
}

/// An [`ExportControl`] that keeps what the host told it.
struct Control {
    cancel: CancelAt,
    rendered: Vec<u64>,
    commits: u32,
}

impl Control {
    fn new(cancel: CancelAt) -> Control {
        Control {
            cancel,
            rendered: Vec::new(),
            commits: 0,
        }
    }
}

impl ExportControl for Control {
    fn rendered(&mut self, done: u64) -> ControlFlow<()> {
        self.rendered.push(done);
        match self.cancel {
            CancelAt::Frame(frame) if done >= frame => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }

    fn commit(&mut self) -> ControlFlow<()> {
        self.commits += 1;
        match self.cancel {
            CancelAt::Commit => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }
}

fn export(host: &dyn SessionHost, plan: &ExportPlan) {
    host.export(plan, &mut Control::new(CancelAt::Never))
        .unwrap();
}

/// Every frame of `file`, and how long it lasts.
fn decode(file: &Path) -> (Rational, Vec<Frame>) {
    let reader = Reader::new(Decoding::Software);
    let MediaSpec::Video(video) = reader.probe(file).unwrap() else {
        panic!("{} is not a video", file.display());
    };
    let mut stream = reader
        .open(file, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let frames = std::iter::from_fn(|| stream.next_frame().unwrap()).collect();
    (video.duration, frames)
}

/// What one exported frame shows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shown {
    Black,
    /// This frame of the counter.
    Counter(u64),
}

fn shown(frame: &Frame) -> Shown {
    let (luma, chroma) = frame.data.split_at((frame.width * frame.height) as usize);
    assert!(
        chroma.iter().all(|&c| c.abs_diff(128) <= 3),
        "grey or black has no colour"
    );
    let mean = luma.iter().map(|&y| u64::from(y)).sum::<u64>() / luma.len() as u64;
    // Counter frame 0 is black too: the suite never expects to see it.
    if mean <= 18 {
        Shown::Black
    } else {
        Shown::Counter((mean - 16 + 3) / 7)
    }
}

fn counted(indices: impl IntoIterator<Item = u64>) -> Vec<Shown> {
    indices.into_iter().map(Shown::Counter).collect()
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

// ----- The contract -----

fn writes_every_frame_of_the_plan_in_order(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.webm");
    let clips = vec![clip(0, 4, 10), clip(4, 7, 2)];

    export(host, &plan(&path, 0, 7, clips));

    let (duration, frames) = decode(&path);
    assert_eq!(duration, r(7, 24));
    assert_eq!(
        frames.iter().map(shown).collect::<Vec<_>>(),
        counted([10, 11, 12, 13, 2, 3, 4])
    );
    assert!(
        frames
            .iter()
            .all(|f| (f.width, f.height) == (WIDTH, HEIGHT))
    );
    assert_eq!(files_in(dir.path()), ["out.webm"]);
}

/// A range starts the file at its first frame, part way into a Clip.
fn writes_a_range_of_the_timeline_from_its_first_frame(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("range.webm");

    export(host, &plan(&path, 6, 4, vec![clip(2, 20, 5)]));

    let (duration, frames) = decode(&path);
    assert_eq!(duration, r(4, 24));
    assert_eq!(frames[0].pts, Rational::ZERO);
    assert_eq!(frames.iter().map(shown).collect::<Vec<_>>(), counted(9..13));
}

fn writes_black_where_no_clip_shows(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gaps.webm");
    // Before the first Clip, between two, and after the last.
    let clips = vec![clip(2, 4, 8), clip(7, 9, 12)];

    export(host, &plan(&path, 0, 11, clips));

    let (duration, frames) = decode(&path);
    assert_eq!(duration, r(11, 24));
    let black = |count| std::iter::repeat_n(Shown::Black, count);
    let expected: Vec<_> = black(2)
        .chain(counted([8, 9]))
        .chain(black(3))
        .chain(counted([12, 13]))
        .chain(black(2))
        .collect();
    assert_eq!(frames.iter().map(shown).collect::<Vec<_>>(), expected);
}

fn tells_of_each_frame_and_commits_once(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let mut control = Control::new(CancelAt::Never);

    host.export(
        &plan(&dir.path().join("out.webm"), 3, 5, Vec::new()),
        &mut control,
    )
    .unwrap();

    assert_eq!(control.rendered, [1, 2, 3, 4, 5]);
    assert_eq!(control.commits, 1);
}

/// Cancelled at any point, it stops and leaves what was at the path.
fn a_cancelled_export_stops_and_changes_nothing(host: &dyn SessionHost) {
    for (cancel, rendered) in [(CancelAt::Frame(2), 2), (CancelAt::Commit, 5)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.webm");
        std::fs::write(&path, "what was there").unwrap();
        let mut control = Control::new(cancel);

        let exported = host.export(&plan(&path, 0, 5, vec![clip(0, 5, 1)]), &mut control);

        assert_eq!(exported, Err(ExportError::Cancelled));
        assert_eq!(control.rendered.len(), rendered);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "what was there");
        assert_eq!(files_in(dir.path()), ["out.webm"]);
    }
}

macro_rules! contract_suite {
    ($suite:ident, $host:expr) => {
        mod $suite {
            use super::*;

            #[test]
            fn writes_every_frame_of_the_plan_in_order() {
                super::writes_every_frame_of_the_plan_in_order(&*$host);
            }
            #[test]
            fn writes_a_range_of_the_timeline_from_its_first_frame() {
                super::writes_a_range_of_the_timeline_from_its_first_frame(&*$host);
            }
            #[test]
            fn writes_black_where_no_clip_shows() {
                super::writes_black_where_no_clip_shows(&*$host);
            }
            #[test]
            fn tells_of_each_frame_and_commits_once() {
                super::tells_of_each_frame_and_commits_once(&*$host);
            }
            #[test]
            fn a_cancelled_export_stops_and_changes_nothing() {
                super::a_cancelled_export_stops_and_changes_nothing(&*$host);
            }
        }
    };
}

/// The host `studio-app` injects, built as its binary builds it.
fn app_host() -> Arc<dyn SessionHost> {
    // Only composing needs the cache directory: an Export keeps nothing there.
    let cache = tempfile::tempdir().expect("temporary cache directory");
    let config = AppConfig::new(cache.path().join("cache"));
    studio_app::build_services(&config)
        .expect("services")
        .session_host
}

contract_suite!(app, app_host());
