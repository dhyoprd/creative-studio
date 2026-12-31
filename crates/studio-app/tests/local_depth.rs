//! Ticket #125: depth maps on this machine. The Model runs on fixture
//! weights, which are noise in the layout of the real ones, so what it says of
//! an image means nothing; that it is what the publisher's implementation
//! says of the same image with the same weights does.
//!
//! Ticket #126: the first Job downloads them, once the user agreed.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::blob;
use common::headless::Headless;
use common::jobs::{Workspace, decode, failure, finish, media, outputs, run};
use common::local::{Local, depth_fixture, depth_manifest, endpoint};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, EngineEvent, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, Capability, ColorMeta, ColorRange, CompileWarning, EditRate, Error, Estimate,
    FailureKind, Format, Frame, FrameRequest, FrameStream, JobPhase, JobRequest, JobStatus,
    MediaError, MediaReader, MediaSink, MediaSpec, MediaWriter, ModelState, NoDownload, NodeId,
    NodeTypeId, ParamValue, PixelFormat, PortRef, ProjectId, Provider, Rational, Reach, Rejection,
    RejectionReason, RoutingPolicy, RunAcceptance, RunId, RunNeed, ShotId, VideoCodec,
    VideoEncoding, VideoSpec, WeightStore, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::local::DEPTH_ANYTHING_V2_SMALL;
use studio_ml::loopback::{Fault, Loopback};
use studio_ml::weights::fixtures::{self, DEPTH};
use studio_ml::weights::{Disk, catalog};

/// How much of a download comes before it is held up.
const PART: usize = 10_000;

fn depth_of(file: &Path) -> JobRequest {
    JobRequest::DepthEstimation { media: media(file) }
}

/// The depth map of the image in `file`.
async fn map(local: &Local, file: &Path) -> (MediaSpec, Frame) {
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[file]);
    let request = depth_of(file);
    let endpoint = endpoint(&*provider, DEPTH);
    let made = outputs(&run(&*provider, &endpoint, &request, &workspace).await);
    let [made] = made.try_into().expect("one map");
    let (spec, mut frames) = decode(&made, PixelFormat::Rgba8);
    assert_eq!(frames.len(), 1);
    (spec, frames.remove(0))
}

/// The grey of each pixel of `map`, which must be grey and opaque.
fn greys(map: &Frame) -> Vec<u8> {
    let pixels = map.data.chunks_exact(4);
    pixels
        .map(|pixel| {
            assert_eq!(pixel, [pixel[0], pixel[0], pixel[0], 255]);
            pixel[0]
        })
        .collect()
}

/// `reference/depth_anything_v2.py` made the expected map with the
/// publisher's own implementation. A build of the network that is wrong in
/// any layer, or that has near and far the wrong way round, is off by far
/// more than one level. CPUs that round differently are not.
#[tokio::test]
async fn it_makes_the_map_the_publishers_implementation_makes() {
    let (_, made) = map(&Local::with_depth(), &depth_fixture("image.png")).await;

    let (_, expected) = decode(&depth_fixture("expected.png"), PixelFormat::Rgba8);
    let (made, expected) = (greys(&made), greys(&expected[0]));
    assert_eq!(made.len(), expected.len());
    let off = made.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b));
    assert_eq!(off.max().filter(|&most| most > 1), None);
}

/// A picture of `width` × `height` that changes from corner to corner.
fn picture(format: PixelFormat, width: u32, height: u32) -> Frame {
    let pixel = |i: u32| {
        let (x, y) = (i % width, i / width);
        let share = |at: u32, of: u32| (at * 255 / of.max(1)) as u8;
        let rgba = [share(x, width), share(y, height), 90, share(x, width)];
        rgba.into_iter()
            .take(if format == PixelFormat::Rgba8 { 4 } else { 3 })
    };
    Frame {
        pts: Rational::ZERO,
        width,
        height,
        format,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: (0..width * height).flat_map(pixel).collect(),
    }
}

fn write(file: &Path, format: PixelFormat, width: u32, height: u32) {
    let still = picture(format, width, height);
    Writer::new().write_still(file, &still).unwrap();
}

#[tokio::test]
async fn a_map_is_an_opaque_png_as_large_as_its_image_whatever_its_shape() {
    let local = Local::with_depth();
    let file = local.dir.path().join("image.png");

    for (width, height) in [(1, 1), (3, 2), (480, 270), (2, 1500), (3000, 4), (301, 97)] {
        write(&file, PixelFormat::Rgb8, width, height);

        let (spec, map) = map(&local, &file).await;

        let MediaSpec::Image(image) = &spec else {
            panic!("expected an image, got {spec:?}");
        };
        assert_eq!((image.width, image.height), (width, height));
        assert_eq!(image.codec, "png");
        let greys = greys(&map);
        let range = (*greys.iter().min().unwrap(), *greys.iter().max().unwrap());
        let whole = if width * height == 1 {
            (0, 0)
        } else {
            (0, 255)
        };
        assert_eq!(range, whole, "{width} x {height}");
    }
}

#[tokio::test]
async fn what_is_transparent_has_the_depth_of_its_colours() {
    let local = Local::with_depth();
    let (opaque, fading) = (
        local.dir.path().join("opaque.png"),
        local.dir.path().join("fading.png"),
    );
    write(&opaque, PixelFormat::Rgb8, 64, 48);
    write(&fading, PixelFormat::Rgba8, 64, 48);

    let (opaque, fading) = (map(&local, &opaque).await.1, map(&local, &fading).await.1);

    assert_eq!(greys(&opaque), greys(&fading));
}

/// Films `frames`, each from its time in milliseconds, until `end`.
fn film(file: &Path, frames: &[(i64, Frame)], end: i64) {
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let (_, first) = &frames[0];
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: first.width,
        height: first.height,
        frame_rate: Rational::new(1000 * frames.len() as i64, end as u32).unwrap(),
        format: first.format,
        color: first.color,
    };
    let mut sink = Writer::new()
        .create_timed(file, &encoding, at(end))
        .unwrap();
    for (starts, frame) in frames {
        let frame = Frame {
            pts: at(*starts),
            ..frame.clone()
        };
        sink.write_frame(&frame).unwrap();
    }
    sink.finish().unwrap();
}

/// `frame` with every colour pushed towards white.
fn faded(frame: &Frame) -> Frame {
    Frame {
        data: frame.data.iter().map(|sample| 200 + sample / 5).collect(),
        ..frame.clone()
    }
}

/// The depth map of the video in `file`: what it says of itself, and its
/// Frames.
async fn map_video(local: &Local, file: &Path) -> (VideoSpec, Vec<Frame>) {
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[file]);
    let endpoint = endpoint(&*provider, DEPTH);
    let statuses = run(&*provider, &endpoint, &depth_of(file), &workspace).await;
    let [made] = outputs(&statuses).try_into().expect("one map");
    match decode(&made, PixelFormat::Rgba8) {
        (MediaSpec::Video(video), frames) => (video, frames),
        (other, _) => panic!("expected a video, got {other:?}"),
    }
}

/// A recording with a variable rate, at a size that no codec likes.
#[tokio::test]
async fn a_videos_map_has_its_size_and_a_frame_at_the_time_of_each_of_its_frames() {
    let local = Local::with_depth();
    let file = local.dir.path().join("video.mkv");
    let shown = picture(PixelFormat::Rgb8, 171, 97);
    let starts = [0, 33, 67, 233, 250, 700];
    let frames = starts.map(|starts| (starts, shown.clone()));
    film(&file, &frames, 1000);
    let (source, filmed) = decode(&file, PixelFormat::Rgba8);

    let (map, made) = map_video(&local, &file).await;

    assert_eq!(map.codec, "ffv1", "it is lossless");
    assert_eq!(MediaSpec::Video(map), source);
    let times = |frames: &[Frame]| frames.iter().map(|f| f.pts).collect::<Vec<_>>();
    assert_eq!(times(&made), times(&filmed));
    assert_eq!(made.len(), starts.len());
}

#[tokio::test]
async fn a_still_scene_has_one_map_throughout_which_is_that_of_the_still() {
    let local = Local::with_depth();
    let (still, video) = (
        local.dir.path().join("still.png"),
        local.dir.path().join("video.mkv"),
    );
    let shown = picture(PixelFormat::Rgb8, 160, 90);
    Writer::new().write_still(&still, &shown).unwrap();
    let frames = [0, 40, 80].map(|starts| (starts, shown.clone()));
    film(&video, &frames, 120);

    let (_, still) = map(&local, &still).await;
    let (_, made) = map_video(&local, &video).await;

    let greys: Vec<_> = made.iter().map(greys).collect();
    assert!(greys.iter().all(|frame| *frame == greys[0]), "it flickers");
    let still = self::greys(&still);
    let off = still.iter().zip(&greys[0]).map(|(a, b)| a.abs_diff(*b));
    assert!(off.max() <= Some(1), "it isn't the still's");
}

/// The same scene again, as another one before it is nearer or farther.
#[tokio::test]
async fn white_and_black_are_the_nearest_and_the_farthest_of_the_whole_video() {
    let local = Local::with_depth();
    let video = local.dir.path().join("video.mkv");
    let shown = picture(PixelFormat::Rgb8, 160, 90);
    let other = faded(&shown);
    film(&video, &[(0, shown), (40, other)], 80);

    let (_, made) = map_video(&local, &video).await;

    let range = |frame: &Frame| {
        let greys = greys(frame);
        (*greys.iter().min().unwrap(), *greys.iter().max().unwrap())
    };
    let ranges: Vec<_> = made.iter().map(range).collect();
    assert_eq!(ranges.iter().map(|(low, _)| low).min(), Some(&0));
    assert_eq!(ranges.iter().map(|(_, high)| high).max(), Some(&255));
    let whole = ranges.iter().filter(|range| **range == (0, 255)).count();
    assert!(whole < 2, "each Frame has a range of its own: {ranges:?}");
}

#[tokio::test]
async fn without_its_weights_or_leave_to_download_them_a_job_fails_and_says_how_to_get_them() {
    let provider = Local::new().provider();
    let image = depth_fixture("image.png");

    for id in [DEPTH, DEPTH_ANYTHING_V2_SMALL] {
        let workspace = Workspace::with_inputs(&[&image]);
        let endpoint = endpoint(&*provider, id);
        let failed = failure(&*provider, &endpoint, &depth_of(&image), &workspace).await;

        assert_eq!(failed.kind, Some(FailureKind::NotDownloaded));
        let how = format!("studio-app models pull {id}");
        assert!(failed.reason.contains(&how), "{failed}");
        assert!(workspace.is_empty());
    }
}

/// How far each of `statuses` that still runs says it is.
fn progress(statuses: &[JobStatus]) -> Vec<f32> {
    let running = statuses.iter().filter_map(|status| match status {
        JobStatus::Running { progress } => Some(*progress),
        _ => None,
    });
    running.collect()
}

/// How much of the fixture's download is on the disk of `local`.
fn received(local: &Local) -> u64 {
    local.weights.status(&depth_manifest()).disk_use
}

/// The `range` of every request to `host`.
fn ranges(host: &Loopback) -> Vec<Option<String>> {
    let requests = host.requests();
    let ranges = requests.iter().map(|request| request.header("range"));
    ranges.map(|range| range.map(str::to_owned)).collect()
}

#[tokio::test]
async fn the_first_job_downloads_the_weights_as_a_phase_with_progress() {
    let host = Loopback::replay([fixtures::host()]);
    host.script("", [Fault::Pause(PART, Duration::from_millis(500))]);
    let local = Local::agreed(&host);
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let endpoint = endpoint(&*provider, DEPTH);
    let phases = [JobPhase::DownloadingWeights, JobPhase::Running];

    let first = Workspace::with_inputs(&[&image]);
    let statuses = run(&*provider, &endpoint, &depth_of(&image), &first).await;

    assert_eq!(outputs(&statuses).len(), 1);
    assert_eq!(first.reported.phases()[..2], phases);
    let heard = progress(&statuses);
    assert!(heard.is_sorted(), "{heard:?}");
    let part = 0.9 * PART as f32 / depth_manifest().size() as f32;
    let paused = heard.iter().any(|at| (at - part).abs() < 0.001);
    assert!(paused, "it never was at {part}: {heard:?}");

    let second = Workspace::with_inputs(&[&image]);
    let statuses = run(&*provider, &endpoint, &depth_of(&image), &second).await;
    assert_eq!(outputs(&statuses).len(), 1);
    assert_eq!(second.reported.phases()[0], JobPhase::Running);
    assert_eq!(host.requests().len(), 1);
}

#[tokio::test]
async fn two_jobs_share_a_download_which_goes_on_when_the_one_that_began_it_is_cancelled() {
    let host = Loopback::replay([fixtures::host()]);
    host.script("", [Fault::Pause(PART, Duration::from_secs(60))]);
    let local = Local::agreed(&host);
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let (endpoint, request) = (endpoint(&*provider, DEPTH), depth_of(&image));
    let (one, other) = (
        Workspace::with_inputs(&[&image]),
        Workspace::with_inputs(&[&image]),
    );
    let submit = async |workspace: &Workspace| {
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        submitted.await.expect("submit")
    };
    let first = submit(&one).await;
    until("got that far", || received(&local) == PART as u64).await;
    let second = submit(&other).await;
    let waits = || other.reported.phases() == [JobPhase::DownloadingWeights];
    until("waited for the download", waits).await;
    assert_eq!(host.requests().len(), 1);

    let cancelled = provider.cancel(&first).await;

    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
    let statuses = finish(&*provider, &second, &other).await;
    assert_eq!(outputs(&statuses).len(), 1);
    assert_eq!(ranges(&host), [None, Some(format!("bytes={PART}-"))]);
}

#[tokio::test]
async fn a_download_that_fails_says_why_and_is_no_reason_to_go_elsewhere() {
    let host = Loopback::replay([fixtures::host()]);
    host.script("", [Fault::Corrupt]);
    let local = Local::agreed(&host);
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let workspace = Workspace::with_inputs(&[&image]);
    let endpoint = endpoint(&*provider, DEPTH);

    let failed = failure(&*provider, &endpoint, &depth_of(&image), &workspace).await;

    assert_eq!(failed.kind, Some(FailureKind::NotDownloaded));
    assert!(
        failed.reason.contains("could not be downloaded"),
        "{failed}"
    );
    assert!(failed.reason.contains("SHA-256"), "{failed}");
    assert_eq!(received(&local), 0, "a wrong file isn't kept");
}

/// Two local Models, one of which is on the disk. The source of the other
/// takes its request and says nothing more.
#[tokio::test]
async fn a_download_holds_up_no_job_whose_weights_are_there() {
    let mut manifests = catalog().into_iter();
    let missing = manifests.find(|manifest| manifest.endpoint.0 == DEPTH_ANYTHING_V2_SMALL);
    let missing = missing.expect("the Model users get");
    let source = missing.files[0].source.clone();
    let host = Loopback::replay([
        fixtures::host(),
        fixtures::serving([(source.clone(), Vec::new())]),
    ]);
    host.script(&source, [Fault::Delay(Duration::from_secs(60))]);
    let local = Local::agreed(&host);
    local.weights.agree_to_download(&missing).unwrap();
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let request = depth_of(&image);
    let there = endpoint(&*provider, DEPTH);
    let first = Workspace::with_inputs(&[&image]);
    let statuses = run(&*provider, &there, &request, &first).await;
    assert_eq!(
        outputs(&statuses).len(),
        1,
        "it has its weights from now on"
    );

    let downloads = Workspace::with_inputs(&[&image]);
    let elsewhere = endpoint(&*provider, DEPTH_ANYTHING_V2_SMALL);
    let submitted = provider.submit(&elsewhere, &request, &downloads.workspace);
    let downloading = submitted.await.expect("submit");
    until("asked for the weights", || host.requests().len() == 2).await;
    let works = Workspace::with_inputs(&[&image]);
    let statuses = run(&*provider, &there, &request, &works).await;

    assert_eq!(outputs(&statuses).len(), 1);
    assert!(
        !works
            .reported
            .phases()
            .contains(&JobPhase::WaitingForDevice)
    );
    let still = provider.poll(&downloading, &downloads.workspace).await;
    assert!(matches!(still, Ok(JobStatus::Running { .. })), "{still:?}");
    assert_eq!(downloads.reported.phases(), [JobPhase::DownloadingWeights]);
    let cancelled = provider.cancel(&downloading).await;
    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
}

/// The real reader, which does something else first.
struct Before<F>(F);

impl<F: Fn() + Send + Sync> MediaReader for Before<F> {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        Reader::new(Decoding::Software).probe(file)
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        (self.0)();
        Reader::new(Decoding::Software).open(file, request)
    }
}

#[tokio::test]
async fn a_job_cancelled_while_it_works_stops_at_its_next_step() {
    let local = Local::with_depth();
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let mut workspace = Workspace::with_inputs(&[&image]);
    let cancel = workspace.workspace.cancel.clone();
    workspace.workspace.media_reader = Arc::new(Before(move || cancel.cancel()));
    let endpoint = endpoint(&*provider, DEPTH);

    let statuses = run(&*provider, &endpoint, &depth_of(&image), &workspace).await;

    assert_eq!(statuses.last(), Some(&JobStatus::Cancelled));
    assert!(workspace.is_empty());
    assert!(!workspace.reported.phases().contains(&JobPhase::Saving));
    // It has let go of its weights.
    let status = local.weights.status(&depth_manifest());
    assert!(!status.in_use);
}

/// The real writer or reader of a video, which calls `.1` with how many
/// Frames went through before each one.
struct Counted<T, F>(T, F, usize);

impl<F: Fn(usize) + Send> FrameStream for Counted<Box<dyn FrameStream>, F> {
    fn spec(&self) -> &MediaSpec {
        self.0.spec()
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        self.0.seek(time)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        (self.1)(self.2);
        self.2 += 1;
        self.0.next_frame()
    }

    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError> {
        self.0.frame_at(time)
    }
}

impl<F: Fn(usize) + Send> MediaSink for Counted<Box<dyn MediaSink>, F> {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), MediaError> {
        (self.1)(self.2);
        self.2 += 1;
        self.0.write_frame(frame)
    }

    fn finish(self: Box<Self>) -> Result<(), MediaError> {
        self.0.finish()
    }
}

/// The real reader and writer, whose videos are [`Counted`].
struct Counting<F>(F);

impl<F: Fn(usize) + Clone + Send + Sync + 'static> MediaReader for Counting<F> {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        Reader::new(Decoding::Software).probe(file)
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        let stream = Reader::new(Decoding::Software).open(file, request)?;
        Ok(Box::new(Counted(stream, self.0.clone(), 0)))
    }
}

impl<F: Fn(usize) + Clone + Send + Sync + 'static> MediaWriter for Counting<F> {
    fn create(&self, _: &Path, _: &VideoEncoding) -> Result<Box<dyn MediaSink>, MediaError> {
        unreachable!("a map keeps the times of its source")
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        let sink = Writer::new().create_timed(file, encoding, end)?;
        Ok(Box::new(Counted(sink, self.0.clone(), 0)))
    }

    fn write_still(&self, _: &Path, _: &Frame) -> Result<(), MediaError> {
        unreachable!("the map of a video is a video")
    }
}

/// While the Model works, and while the map is written.
#[tokio::test]
async fn a_video_job_stops_between_frames_and_leaves_nothing() {
    let local = Local::with_depth();
    let provider = local.provider();
    let video = local.dir.path().join("video.mkv");
    let shown = picture(PixelFormat::Rgb8, 64, 48);
    let frames: Vec<_> = (0..6).map(|i| (i * 40, shown.clone())).collect();
    film(&video, &frames, 240);
    let endpoint = endpoint(&*provider, DEPTH);

    for writing in [false, true] {
        let mut workspace = Workspace::with_inputs(&[&video]);
        let cancel = workspace.workspace.cancel.clone();
        let seen = Arc::new(AtomicUsize::new(0));
        let last = seen.clone();
        let on_the_way = Counting(move |frame| {
            last.store(frame, Ordering::SeqCst);
            if frame == 2 {
                cancel.cancel();
            }
        });
        match writing {
            true => workspace.workspace.media_writer = Arc::new(on_the_way),
            false => workspace.workspace.media_reader = Arc::new(on_the_way),
        }

        let statuses = run(&*provider, &endpoint, &depth_of(&video), &workspace).await;

        assert_eq!(statuses.last(), Some(&JobStatus::Cancelled));
        assert_eq!(seen.load(Ordering::SeqCst), 2, "it went on");
        assert!(workspace.is_empty());
        let saving = workspace.reported.phases().contains(&JobPhase::Saving);
        assert_eq!(saving, writing);
    }
}

#[tokio::test]
async fn a_video_job_says_how_far_it_is_frame_by_frame() {
    let local = Local::with_depth();
    let provider = local.provider();
    let video = local.dir.path().join("video.mkv");
    let shown = picture(PixelFormat::Rgb8, 64, 48);
    let frames: Vec<_> = (0..4).map(|i| (i * 40, shown.clone())).collect();
    film(&video, &frames, 160);
    let mut workspace = Workspace::with_inputs(&[&video]);
    // Long enough before each Frame for the poll to see how far it is.
    let slow = |_| std::thread::sleep(Duration::from_millis(150));
    workspace.workspace.media_reader = Arc::new(Counting(slow));
    let endpoint = endpoint(&*provider, DEPTH);

    let statuses = run(&*provider, &endpoint, &depth_of(&video), &workspace).await;

    assert_eq!(outputs(&statuses).len(), 1);
    let heard = progress(&statuses);
    assert!(heard.is_sorted(), "{heard:?}");
    for done in 1..=4 {
        let share = 0.95 * done as f32 / 4.0;
        let said = heard.iter().any(|at| (at - share).abs() < 0.001);
        assert!(said, "it never was at {share}: {heard:?}");
    }
}

/// A disk with too little room for the depths of a video.
struct Full;

impl Disk for Full {
    fn available(&self, _: &Path) -> std::io::Result<u64> {
        Ok(1_000_000)
    }

    fn append(&self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
        std::io::Write::write_all(file, bytes)
    }
}

#[tokio::test]
async fn a_video_whose_depths_dont_fit_on_the_disk_fails_before_the_model_starts() {
    let Local { dir, weights } = Local::with_depth();
    let weights = Arc::into_inner(weights).unwrap().on_disk(Arc::new(Full));
    let local = Local {
        dir,
        weights: Arc::new(weights),
    };
    let provider = local.provider();
    let (image, video) = (
        depth_fixture("image.png"),
        local.dir.path().join("video.mkv"),
    );
    let shown = picture(PixelFormat::Rgb8, 160, 90);
    let frames: Vec<_> = (0..300).map(|i| (i * 40, shown.clone())).collect();
    film(&video, &frames, 12_000);
    let endpoint = endpoint(&*provider, DEPTH);

    let workspace = Workspace::with_inputs(&[&video]);
    let failed = failure(&*provider, &endpoint, &depth_of(&video), &workspace).await;

    assert!(failed.reason.contains("300 Frames"), "{failed}");
    assert!(failed.reason.contains("1 MB free"), "{failed}");
    assert!(workspace.is_empty());
    let workspace = Workspace::with_inputs(&[&image]);
    let statuses = run(&*provider, &endpoint, &depth_of(&image), &workspace).await;
    assert_eq!(outputs(&statuses).len(), 1, "an image needs no room");
}

/// Waits until `condition`, which another thread brings about.
async fn until(what: &str, condition: impl Fn() -> bool) {
    let began = Instant::now();
    while !condition() {
        assert!(began.elapsed() < Duration::from_secs(30), "never {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn one_job_at_a_time_and_a_waiting_one_can_be_cancelled() {
    let local = Local::with_depth();
    let provider = local.provider();
    let image = depth_fixture("image.png");
    let request = depth_of(&image);
    let endpoint = endpoint(&*provider, DEPTH);
    let go = Arc::new(AtomicBool::new(false));
    let held = go.clone();
    let mut first = Workspace::with_inputs(&[&image]);
    first.workspace.media_reader = Arc::new(Before(move || {
        let began = Instant::now();
        while !held.load(Ordering::SeqCst) && began.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }));
    let (second, third) = (
        Workspace::with_inputs(&[&image]),
        Workspace::with_inputs(&[&image]),
    );
    let submit = async |workspace: &Workspace| {
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        submitted.await.expect("submit")
    };

    let running = submit(&first).await;
    let runs = || first.reported.phases().contains(&JobPhase::Running);
    until("running", runs).await;
    let waiting = [submit(&second).await, submit(&third).await];
    for workspace in [&second, &third] {
        let waits = || {
            workspace
                .reported
                .phases()
                .contains(&JobPhase::WaitingForDevice)
        };
        until("waiting", waits).await;
        assert!(!workspace.reported.phases().contains(&JobPhase::Running));
    }
    let cancelled = provider.cancel(&waiting[0]).await;
    go.store(true, Ordering::SeqCst);

    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
    assert_eq!(
        outputs(&finish(&*provider, &running, &first).await).len(),
        1
    );
    let last = finish(&*provider, &waiting[1], &third).await;
    assert_eq!(outputs(&last).len(), 1);
}

/// A Shot whose Depth map Node works from an imported image, driven through
/// the API alone. The Node is pinned to the fixture weights.
struct Bench<'a> {
    studio: &'a mut dyn Studio,
    bundle: PathBuf,
    project: ProjectId,
    shot: ShotId,
    depth: NodeId,
}

impl<'a> Bench<'a> {
    fn new(studio: &'a mut dyn Studio, bundles: &Path) -> Bench<'a> {
        Bench::of(studio, bundles, depth_fixture("image.png"))
    }

    /// One whose Node works from `path` instead.
    fn of(studio: &'a mut dyn Studio, bundles: &Path, path: PathBuf) -> Bench<'a> {
        let created = send(
            studio,
            Command::CreateProject {
                path: bundles.to_owned(),
                name: "Lighthouse".to_owned(),
                script: String::new(),
                edit_rate: EditRate::new(24, 1).unwrap(),
                primary_format: Format::new(128, 96).unwrap(),
            },
        );
        let Reply::Opened {
            project, bundle, ..
        } = created
        else {
            panic!("expected Opened, got {created:?}");
        };
        studio.watch(project);
        studio.watch_engine();
        let created = send(
            studio,
            Command::CreateShot {
                project,
                name: "Lighthouse".to_owned(),
                scene: None,
                index: None,
            },
        );
        let Reply::ShotCreated { shot, .. } = created else {
            panic!("expected ShotCreated, got {created:?}");
        };
        let imported = send(studio, Command::ImportMedia { project, path });
        let Reply::AssetImported { asset, .. } = imported else {
            panic!("expected AssetImported, got {imported:?}");
        };
        let mut add = |node_type: &str, params: &[(&str, ParamValue)]| {
            let params = params
                .iter()
                .map(|(name, v)| ((*name).to_owned(), v.clone()));
            let command = Command::AddNode {
                project,
                owner: shot.into(),
                node_type: NodeTypeId::new(node_type),
                params: params.collect(),
            };
            match send(studio, command) {
                Reply::NodeAdded { node, .. } => node,
                other => panic!("expected NodeAdded, got {other:?}"),
            }
        };
        let image = add("asset_source", &[("asset", ParamValue::Asset(asset))]);
        let depth = add("depth_map", &[]);
        for command in [
            Command::Connect {
                project,
                owner: shot.into(),
                from: PortRef::new(image, "media"),
                to: PortRef::new(depth, "media"),
            },
            Command::SetOutputNode {
                project,
                owner: shot.into(),
                node: depth,
                output: true,
            },
            Command::PinEndpoint {
                project,
                owner: shot.into(),
                node: depth,
                endpoint: Some(depth_manifest().endpoint),
            },
        ] {
            send(studio, command);
        }
        Bench {
            studio,
            bundle,
            project,
            shot,
            depth,
        }
    }

    fn reach(&mut self, reach: Reach) {
        let policy = RoutingPolicy {
            reach,
            ..RoutingPolicy::default()
        };
        let project = self.project;
        send(self.studio, Command::SetRoutingPolicy { project, policy });
    }

    /// Asks for a new result of the Node, which no cache has.
    fn reroll(&mut self) {
        let command = Command::Reroll {
            project: self.project,
            owner: self.shot.into(),
            node: self.depth,
        };
        send(self.studio, command);
    }

    fn try_run(&mut self, items: &[RunNeed]) -> Result<RunId, Error> {
        let acceptance = (!items.is_empty()).then(|| RunAcceptance {
            items: items.to_vec(),
            ..RunAcceptance::default()
        });
        let started = self.studio.request(Request::new(Command::Run {
            project: self.project,
            owner: self.shot.into(),
            targets: None,
            acceptance,
        }))?;
        let Reply::RunStarted { run } = started else {
            panic!("expected RunStarted, got {started:?}");
        };
        Ok(run)
    }

    /// Runs the Shot with `items` agreed to, and returns every event of it.
    fn run(&mut self, items: &[RunNeed]) -> Vec<Event> {
        self.try_run(items).expect("the Run starts");
        self.until(|event| matches!(event, Event::RunFinished { .. }))
    }

    /// The events up to the first that is `last`.
    fn until(&mut self, last: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        while !seen.last().is_some_and(&last) {
            seen.push(self.studio.next_event());
        }
        seen
    }

    /// Why the pinned Endpoint can't be used, if it can't: as a compile says,
    /// and the list of Endpoints with it.
    fn rejection(&mut self) -> Option<RejectionReason> {
        let endpoint = depth_manifest().endpoint;
        let (_, rejected) = self.listed(Some(self.project));
        let listed = rejected.expect("a project was given");
        let mut listed = listed.into_iter();
        let listed = listed.find(|rejection| rejection.endpoint == endpoint);
        let listed = listed.map(|rejection| rejection.reason);
        let compiled = self.studio.request(Request::new(Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        }));
        match compiled {
            Ok(_) => assert_eq!(listed, None),
            Err(Error::GraphInvalid { errors, .. }) => {
                let reason = listed.as_ref().expect("the list says so too");
                let said = format!("{errors:?}");
                assert!(said.contains(&format!("{reason:?}")), "{said}");
            }
            Err(other) => panic!("{other}"),
        }
        listed
    }

    /// Whether the weights are there by the list of Endpoints, which has the
    /// Endpoints ruled out in `project` with it.
    fn listed(&mut self, project: Option<ProjectId>) -> (bool, Option<Vec<Rejection>>) {
        let capability = Capability::DepthEstimation;
        let command = Command::ListEndpoints {
            capability,
            project,
        };
        let Reply::Endpoints {
            weights, rejected, ..
        } = send(self.studio, command)
        else {
            panic!("expected Endpoints");
        };
        let manifest = depth_manifest();
        let mut weights = weights.into_iter();
        let ours = weights.find(|weights| weights.endpoint == manifest.endpoint);
        let ours = ours.expect("it runs on weights");
        assert_eq!(ours.size, manifest.size());
        (ours.downloaded, rejected)
    }

    fn is_downloaded(&mut self) -> bool {
        self.listed(None).0
    }

    /// The size of the download that a new result needs first, if one does, as
    /// the compiled Node says.
    fn first_download(&mut self) -> Option<u64> {
        let command = Command::Compile {
            project: self.project,
            owner: self.shot.into(),
        };
        let Reply::Compiled { dag, .. } = send(self.studio, command) else {
            panic!("expected Compiled");
        };
        let mut nodes = dag.nodes.into_iter();
        let node = nodes.find(|node| node.id == self.depth);
        let warnings = node.expect("the Node").warnings.into_iter();
        let mut sizes = warnings.filter_map(|warning| match warning {
            CompileWarning::FirstDownload { size } => Some(size),
            _ => None,
        });
        sizes.next()
    }

    fn outcome(&self, events: &[Event]) -> NodeOutcome {
        let finished = events.iter().find_map(|event| match event {
            Event::NodeFinished { node, outcome, .. } if *node == self.depth => Some(outcome),
            _ => None,
        });
        finished.expect("the Node finished").clone()
    }

    /// Fails unless the Take of `events` is the map that the publisher's
    /// implementation makes.
    fn assert_made_the_map(&mut self, events: &[Event]) {
        let made = self.made(events);
        let near = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1);
        let (map, expected) = (
            decode(&made, PixelFormat::Rgb8),
            decode(&depth_fixture("expected.png"), PixelFormat::Rgb8),
        );
        assert_eq!(map.1[0].data.len(), expected.1[0].data.len());
        assert!(near(&map.1[0].data, &expected.1[0].data));
    }

    /// The file of the Take of `events`.
    fn made(&mut self, events: &[Event]) -> PathBuf {
        let Some(Event::RunFinished {
            outcome: RunOutcome::Succeeded,
            take: Some(take),
            ..
        }) = events.last()
        else {
            panic!("expected a Take, got {events:#?}");
        };
        let project = self.project;
        let Reply::Snapshot { snapshot } = send(self.studio, Command::Snapshot { project }) else {
            panic!("expected Snapshot");
        };
        let takes = &snapshot.project.storyboard.shot(self.shot).unwrap().takes;
        let take = takes.iter().find(|t| t.id == *take).expect("the Take");
        let assets = &snapshot.project.assets;
        let made = assets.iter().find(|a| a.id == take.outputs[0].asset);
        blob(&self.bundle, &made.expect("the map").blob.to_hex())
    }
}

fn send(studio: &mut dyn Studio, command: Command) -> Reply {
    studio.request(Request::new(command)).unwrap()
}

/// What a Run needs that would download the fixture weights.
fn download() -> RunNeed {
    let manifest = depth_manifest();
    let size = manifest.size();
    RunNeed::Download { manifest, size }
}

fn missing(why: NoDownload) -> RejectionReason {
    let size = depth_manifest().size();
    RejectionReason::WeightsMissing { size, why }
}

/// Whether `event` says that a Job is downloading and has something.
fn is_downloading(event: &Event) -> bool {
    matches!(
        event,
        Event::NodeProgress {
            phase: Some(JobPhase::DownloadingWeights),
            progress,
            ..
        } if *progress > 0.0
    )
}

/// A client maps the depth of an imported image with a Model it doesn't have.
/// It is told what would be downloaded and agrees; the Job downloads it and
/// makes the map; and from then on that works offline and asks nothing. It
/// sets no Provider Key, and nothing asks about the user's image: that stays
/// on this machine.
fn walk(studio: &mut dyn Studio, bundles: &Path, host: &Loopback) {
    let mut bench = Bench::new(studio, bundles);
    assert!(!bench.is_downloaded());
    assert_eq!(bench.first_download(), Some(depth_manifest().size()));

    bench.reach(Reach::Offline);
    assert_eq!(bench.rejection(), Some(missing(NoDownload::Offline)));
    assert!(matches!(
        bench.try_run(&[download()]),
        Err(Error::GraphInvalid { .. })
    ));
    bench.reach(Reach::LocalOnly);
    assert_eq!(bench.rejection(), None);

    let Err(Error::AcceptanceRequired { new_cost, needs }) = bench.try_run(&[]) else {
        panic!("it started without asking");
    };
    assert_eq!(needs, [download()]);
    assert_eq!(new_cost, Estimate::default());
    assert_eq!(host.requests().len(), 0);

    let events = bench.run(&needs);
    assert_eq!(bench.outcome(&events), NodeOutcome::Executed);
    let phase = |event: &Event| match event {
        Event::NodeProgress { phase, .. } => *phase,
        _ => None,
    };
    let mut phases: Vec<JobPhase> = events.iter().filter_map(phase).collect();
    phases.dedup();
    assert_eq!(phases[0], JobPhase::DownloadingWeights);
    assert!(phases.contains(&JobPhase::Running), "{phases:?}");
    bench.assert_made_the_map(&events);
    assert!(bench.is_downloaded());
    assert_eq!(bench.first_download(), None);
    loop {
        // Whoever shows the Models hears of it too.
        if let EngineEvent::ModelUpdated { status } = bench.studio.next_engine_event()
            && status.manifest == depth_manifest()
        {
            assert_eq!(status.state, ModelState::Downloaded);
            break;
        }
    }

    bench.reach(Reach::Offline);
    let again = bench.run(&[]);
    assert_eq!(bench.outcome(&again), NodeOutcome::DiskHit);
    bench.reroll();
    let anew = bench.run(&[]);
    assert_eq!(bench.outcome(&anew), NodeOutcome::Executed);
    bench.assert_made_the_map(&anew);
    assert_eq!(host.requests().len(), 1);
}

#[test]
fn the_first_run_of_a_depth_map_downloads_its_model_in_process() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));

    walk(&mut InProcess::new(&root.engine), root.bundles(), &host);
}

#[test]
fn the_first_run_of_a_depth_map_downloads_its_model_over_json_rpc() {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    let dir = tempfile::tempdir().unwrap();
    let flags = ["--test-loopback-port", &port, "--allow-model-downloads"];
    let engine = Headless::start_with(dir, &flags);

    walk(&mut engine.client(), &engine.bundles(), &host);
}

/// The same Node takes a video, and its Take is the video of its maps.
fn a_video_is_mapped_by_the_same_node(studio: &mut dyn Studio, bundles: &Path) {
    let video = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures/counter-h264.mp4");
    let mut bench = Bench::of(studio, bundles, video.clone());

    let events = bench.run(&[download()]);

    let (MediaSpec::Video(source), MediaSpec::Video(map)) =
        (media(&video).spec, media(&bench.made(&events)).spec)
    else {
        panic!("the map of a video is one");
    };
    assert_eq!((map.width, map.height), (source.width, source.height));
    assert_eq!((map.frames, map.duration), (source.frames, source.duration));
}

#[test]
fn a_video_is_mapped_by_the_same_node_in_process() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));

    a_video_is_mapped_by_the_same_node(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_video_is_mapped_by_the_same_node_over_json_rpc() {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    let dir = tempfile::tempdir().unwrap();
    let flags = ["--test-loopback-port", &port, "--allow-model-downloads"];
    let engine = Headless::start_with(dir, &flags);

    a_video_is_mapped_by_the_same_node(&mut engine.client(), &engine.bundles());
}

#[test]
fn a_cancelled_run_stops_its_download_and_the_next_carries_on_without_asking() {
    let host = Loopback::replay([fixtures::host()]);
    host.script("", [Fault::Pause(PART, Duration::from_secs(60))]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles());
    let run = bench.try_run(&[download()]).unwrap();
    bench.until(is_downloading);

    let project = bench.project;
    send(bench.studio, Command::CancelRun { project, run });

    let events = bench.until(|event| matches!(event, Event::RunFinished { .. }));
    let Some(Event::RunFinished { outcome, .. }) = events.last() else {
        unreachable!("it ends with that");
    };
    assert_eq!(*outcome, RunOutcome::Cancelled);
    let stopped = loop {
        if let EngineEvent::ModelUpdated { status } = bench.studio.next_engine_event()
            && status.manifest == depth_manifest()
        {
            break status;
        }
    };
    assert_eq!(stopped.state, ModelState::NotDownloaded);
    assert_eq!(stopped.disk_use, PART as u64);

    let events = bench.run(&[]);
    assert_eq!(bench.outcome(&events), NodeOutcome::Executed);
    assert_eq!(ranges(&host), [None, Some(format!("bytes={PART}-"))]);
}

#[test]
fn deleting_a_model_makes_the_next_run_ask_again() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    let mut studio = InProcess::new(&root.engine);
    let mut bench = Bench::new(&mut studio, root.bundles());
    bench.run(&[download()]);
    let endpoint = depth_manifest().endpoint;
    send(bench.studio, Command::DeleteModel { endpoint });
    assert!(!bench.is_downloaded());

    // What is cached needs no Model.
    let cached = bench.run(&[]);
    assert_eq!(bench.outcome(&cached), NodeOutcome::DiskHit);
    bench.reroll();
    let Err(Error::AcceptanceRequired { needs, .. }) = bench.try_run(&[]) else {
        panic!("it would download what the user deleted");
    };
    assert_eq!(needs, [download()]);
}

#[test]
fn a_headless_engine_that_was_not_told_it_may_download_rules_the_endpoint_out() {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    let dir = tempfile::tempdir().unwrap();
    let engine = Headless::start_with(dir, &["--test-loopback-port", &port]);
    let mut client = engine.client();
    let mut bench = Bench::new(&mut client, &engine.bundles());

    assert_eq!(bench.rejection(), Some(missing(NoDownload::NotAllowedHere)));
    let refused = bench.try_run(&[download()]).unwrap_err().to_string();
    for how in ["studio-app models pull", "--allow-model-downloads"] {
        assert!(refused.contains(how), "{refused}");
    }
    assert_eq!(host.requests().len(), 0);

    // Asking for the Model itself is another matter.
    send(
        bench.studio,
        Command::DownloadModel {
            endpoint: depth_manifest().endpoint,
            accept_licences: false,
        },
    );
    loop {
        if let EngineEvent::ModelUpdated { status } = bench.studio.next_engine_event()
            && status.state == ModelState::Downloaded
        {
            break;
        }
    }
    assert_eq!(bench.rejection(), None);
    let events = bench.run(&[]);
    assert_eq!(bench.outcome(&events), NodeOutcome::Executed);
}

/// `studio-ml/reference/README.md` says how to run it.
#[tokio::test]
#[ignore = "needs the real weights, which are too large for CI"]
async fn with_its_real_weights_it_makes_the_publishers_map() {
    let file = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let image = file("DEPTH_IMAGE");
    let (_, expected) = decode(&file("DEPTH_EXPECTED"), PixelFormat::Rgba8);
    let local = Local::with_files(DEPTH_ANYTHING_V2_SMALL, &[&file("DEPTH_WEIGHTS")]);
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[&image]);
    let endpoint = endpoint(&*provider, DEPTH_ANYTHING_V2_SMALL);

    let began = Instant::now();
    let statuses = run(&*provider, &endpoint, &depth_of(&image), &workspace).await;
    let took = began.elapsed();

    let [made] = outputs(&statuses).try_into().expect("one map");
    let made = greys(&decode(&made, PixelFormat::Rgba8).1[0]);
    let expected = greys(&expected[0]);
    assert_eq!(made.len(), expected.len());
    let off = made.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b));
    let (most, all) = off.fold((0, 0), |(most, all), off| {
        (most.max(off), all + u64::from(off))
    });
    let average = all as f64 / made.len() as f64;
    println!("off by {average:.4} levels on average, {most} at most, in {took:?}");
    assert!(most <= 1, "{most}");
}
