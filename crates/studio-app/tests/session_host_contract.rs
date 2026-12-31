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
    AudioSpec, BlobHash, ExportCodec, ExportControl, ExportError, ExportPlan, ExportSettings,
    Exported, Format, Frame, FrameRequest, HeardClip, MediaReader, MediaSpec, MediaWriter,
    PixelFormat, PlannedClip, PlaybackClip, PlaybackTrack, Rational, SessionHost, SoundFormat,
    TrackSound, VideoSound,
};
use studio_media::{Decoding, Reader, Writer};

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
        sounds: None,
    }
}

/// A file of `samples`, in stereo, in `dir`.
fn sound(dir: &Path, name: &str, samples: &[f32]) -> PathBuf {
    let file = dir.join(name);
    let mut sink = Writer::new()
        .create_sound(&file, SoundFormat::PROJECT)
        .unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
    file
}

/// All of `file`, heard from the `start`th sample of the Timeline on for up to
/// ten seconds.
fn heard(file: PathBuf, start: i64) -> PlaybackTrack {
    let clip = PlaybackClip {
        blob: BlobHash::of(b"sound"),
        file,
        start: r(start, 48_000),
        end: r(start + 480_000, 48_000),
        in_point: Rational::ZERO,
    };
    PlaybackTrack {
        sound: TrackSound::default(),
        clips: vec![HeardClip::plain(clip)],
    }
}

/// The left channel of all the sound in `file`, from its first Frame on, and how
/// it is encoded.
fn decode_sound(file: &Path) -> (AudioSpec, Vec<f32>) {
    let reader = Reader::new(Decoding::Software);
    let measured = reader.measure_sound(file, &|| false).unwrap();
    let Some(VideoSound::Heard(spec)) = measured else {
        panic!("{} has no sound: {measured:?}", file.display());
    };
    let mut stream = reader.open_sound(file, SoundFormat::PROJECT).unwrap();
    let (mut all, mut some) = (Vec::new(), vec![0.0; 4096]);
    loop {
        let read = stream.read(&mut some).unwrap();
        if read == 0 {
            return (spec, all);
        }
        all.extend(some[..read * 2].iter().step_by(2));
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

        let mut plan = plan(&path, 0, 5, vec![clip(0, 5, 1)]);
        plan.sounds = Some(Vec::new());

        let exported = host.export(&plan, &mut control);

        assert_eq!(exported, Err(ExportError::Cancelled));
        assert_eq!(control.rendered.len(), rendered);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "what was there");
        assert_eq!(files_in(dir.path()), ["out.webm"]);
    }
}

/// The click starts with the only bright Frame, whichever Frame the file starts
/// with and whatever the codec's own delay.
fn a_click_in_the_sound_meets_a_flash_in_the_picture(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    // A quarter of a second of silence, a millisecond of sound, and silence.
    let mut samples = vec![0.0; 24_000];
    samples.extend([0.8; 96]);
    samples.resize(48_000, 0.0);
    let click = sound(dir.path(), "click.wav", &samples);
    for codec in [ExportCodec::Vp9, ExportCodec::Av1] {
        for first_frame in [0, 7] {
            let path = dir.path().join(format!("{codec:?}-{first_frame}.webm"));
            // Frame 30 starts at 1.25 s.
            let mut plan = plan(&path, first_frame, 48 - first_frame, vec![clip(30, 31, 23)]);
            plan.settings.codec = codec;
            plan.sounds = Some(vec![heard(click.clone(), 48_000)]);

            export(host, &plan);

            let (duration, frames) = decode(&path);
            let shown = Vec::from_iter(frames.iter().map(shown));
            let flash = shown.iter().position(|&shown| shown != Shown::Black);
            let flash = flash.expect("a flash");
            assert_eq!(flash as u64, 30 - first_frame);
            let (spec, left) = decode_sound(&path);
            assert_eq!(spec.codec, "opus");
            assert_eq!((spec.sample_rate, spec.channels), (48_000, 2));
            assert_eq!(spec.duration, duration, "as long as the picture");
            assert_eq!(left.len() as u64, 2000 * (48 - first_frame));
            let first = left.iter().position(|sample| sample.abs() > 0.4);
            let first = first.expect("a click") as i64;
            // What is before it is no more than the codec's own smear.
            let late = first - 2000 * flash as i64;
            assert!(late.abs() <= 24, "{codec:?}: {late} samples late");
        }
    }
}

/// At a rate whose frames aren't whole samples, and past where the sound ends.
fn the_sound_covers_exactly_the_frames(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    // 1 kHz, for a fifth of a second.
    let tone = (0..2 * 9_600).map(|i| 0.5 * ((i / 2) as f32 * std::f32::consts::TAU / 48.0).sin());
    let tone = sound(dir.path(), "tone.wav", &Vec::from_iter(tone));
    for (first_frame, frames, samples) in [(0, 10, 16_016), (1, 10, 16_016), (3, 1, 1602)] {
        let path = dir.path().join("out.webm");
        let mut plan = plan(&path, first_frame, frames, Vec::new());
        plan.frame_rate = r(30_000, 1001);
        plan.sounds = Some(vec![heard(tone.clone(), 0)]);

        export(host, &plan);

        let (_, left) = decode_sound(&path);
        assert_eq!(left.len(), samples, "{frames} from {first_frame}");
        // It is heard from its first sample on, for as long as there is any.
        let mut waves = left[..960].chunks(48);
        assert!(waves.all(|wave| wave.iter().any(|sample| sample.abs() > 0.3)));
        let over = 9_600 - (first_frame as usize * 48_048).div_ceil(30);
        if let Some(rest) = left.get(over + 240..) {
            assert!(rest.iter().all(|sample| sample.abs() < 0.05));
        }
    }
}

fn no_sound_in_the_plan_is_none_in_the_file(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.webm");
    let clips = vec![clip(0, 4, 10)];
    export(host, &plan(&path, 0, 4, clips.clone()));
    let measured = Reader::new(Decoding::Software).measure_sound(&path, &|| false);
    assert_eq!(measured, Ok(Some(VideoSound::Silent { note: None })));

    // Tracks with nothing to be heard make a sound that is silent.
    let mut plan = plan(&path, 0, 4, clips);
    plan.sounds = Some(Vec::new());
    export(host, &plan);
    let (_, left) = decode_sound(&path);
    assert_eq!(left, vec![0.0; 8000]);
}

fn sound_over_full_scale_is_told_of(host: &dyn SessionHost) {
    let dir = tempfile::tempdir().unwrap();
    let steady = sound(dir.path(), "steady.wav", &[0.75; 9_600]);
    let mut plan = plan(&dir.path().join("out.webm"), 0, 4, Vec::new());
    let one = heard(steady.clone(), 0);
    for (sounds, is_over) in [(vec![one.clone()], false), (vec![one.clone(), one], true)] {
        plan.sounds = Some(sounds);
        let exported = host.export(&plan, &mut Control::new(CancelAt::Never));
        assert_eq!(exported, Ok(Exported { is_over }));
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
            fn a_click_in_the_sound_meets_a_flash_in_the_picture() {
                super::a_click_in_the_sound_meets_a_flash_in_the_picture(&*$host);
            }
            #[test]
            fn the_sound_covers_exactly_the_frames() {
                super::the_sound_covers_exactly_the_frames(&*$host);
            }
            #[test]
            fn no_sound_in_the_plan_is_none_in_the_file() {
                super::no_sound_in_the_plan_is_none_in_the_file(&*$host);
            }
            #[test]
            fn sound_over_full_scale_is_told_of() {
                super::sound_over_full_scale_is_told_of(&*$host);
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
