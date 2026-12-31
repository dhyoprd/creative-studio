//! Ticket #129: the depth maps of videos made on fal. An imported video is
//! mapped once the user agreed that it leaves this machine, in process and
//! over JSON-RPC against the real `studio-app --headless`; and what the
//! adapter makes of the answers it gets. A server on this machine stands in
//! for fal.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::fal::{DEPTH_ENDPOINT, depth_of, fal, footage, picture, uploaded_to};
use common::film::Film;
use common::headless::Headless;
use common::jobs::{Workspace, decode, failure, outputs, run};
use common::local::endpoint;
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_app::AppConfig;
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    Capability, ColorMeta, ColorRange, CompileError, EndpointId, Error, Frame, JobFailure,
    JobHandle, JobRecord, JobState, LimitUnmet, MediaError, MediaKind, MediaSink, MediaSpec,
    MediaWriter, ParamValue, PixelFormat, PortRef, ProviderError, Rational, Reach, RejectionReason,
    RoutingPolicy, RoutingPreset, RunAcceptance, RunNeed, Usd, VideoCodec, VideoEncoding,
    YuvMatrix,
};
use studio_media::Writer;
use studio_ml::local::DEPTH_ANYTHING_V2_SMALL;
use studio_ml::loopback::{Body, Loopback, Received, Recording};

/// In the URL that an upload goes to, and of no other request.
const UPLOAD: &str = "?scrubbed";

type Check = fn(&mut dyn Studio, &Path, &Loopback);

fn in_process(vendor: Loopback, check: Check) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    check(&mut InProcess::new(&root.engine), root.bundles(), &vendor);
}

fn over_json_rpc(vendor: Loopback, check: Check) {
    let port = vendor.port().to_string();
    let flags = ["--test-loopback-port", &port];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles(), &vendor);
}

/// The only request with `method` to a URL that ends in `end`.
fn sent(vendor: &Loopback, method: &str, end: &str) -> Received {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().ends_with(end);
    let requests: Vec<_> = vendor.requests().into_iter().filter(asked).collect();
    let [request] = requests.try_into().expect("one request");
    request
}

/// The brightness of every pixel of `frame`, which is grey.
fn greys(frame: &Frame) -> Vec<u8> {
    let pixels = frame.data.chunks_exact(3);
    pixels
        .map(|pixel| {
            assert_eq!(pixel, [pixel[0]; 3]);
            pixel[0]
        })
        .collect()
}

/// The video is the user's own. It goes nowhere before they have agreed,
/// knowing what becomes of it, and what goes is a copy without its sound.
fn an_imported_video_is_mapped_once_the_user_agrees(
    studio: &mut dyn Studio,
    bundles: &Path,
    vendor: &Loopback,
) {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 24, (1920, 1080));
    let video = footage().with_file_name("counter-sound.webm");
    let asset = film.import(&video);
    let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
    let depth = film.add("depth_map", []);
    film.connect((source, "media"), (depth, "media"));
    film.pin(depth, DEPTH_ENDPOINT);
    film.set_output(depth);

    let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
        panic!("expected to be asked");
    };

    let [RunNeed::MediaConsent { endpoint, terms }] = &needs[..] else {
        panic!("expected to be asked for the video, got {needs:?}");
    };
    assert_eq!(*endpoint, EndpointId(DEPTH_ENDPOINT.to_owned()));
    let terms = terms.as_deref().unwrap_or_default();
    for said in ["video", "sound", "24 hours", "anyone", "90 days", "7 days"] {
        assert!(terms.contains(said), "{said} in {terms}");
    }
    assert!(vendor.requests().is_empty());

    let accepted = RunAcceptance {
        items: needs.clone(),
        ..RunAcceptance::default()
    };
    film.start(Some(accepted)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);

    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("copy.webm");
    let uploaded = sent(vendor, "PUT", UPLOAD).body;
    let holds = |codec: &[u8]| uploaded.windows(codec.len()).any(|w| w == codec);
    assert!(holds(b"V_VP9") && !holds(b"A_OPUS"), "its sound stays here");
    std::fs::write(&copy, &uploaded).unwrap();
    let (_, frames) = decode(&copy, PixelFormat::Nv12);
    let (_, filmed) = decode(&video, PixelFormat::Nv12);
    assert_eq!(frames.len(), filmed.len());
    for (copy, frame) in frames.iter().zip(&filmed) {
        assert_eq!(copy.pts, frame.pts);
        let samples = copy.data.iter().zip(&frame.data);
        let off = samples.map(|(a, b)| a.abs_diff(*b)).max();
        assert!(off <= Some(2), "it is off by {off:?}");
    }

    let link = uploaded_to(&Recording::load("fal/video_mapped"));
    let submission = sent(vendor, "POST", DEPTH_ENDPOINT);
    let input: serde_json::Value = serde_json::from_slice(&submission.body).unwrap();
    assert_eq!(input["video_url"], *link);
    let assets = film.assets();
    let [_, (MediaSpec::Video(map), _)] = &assets[..] else {
        panic!("expected the video and its map, got {assets:?}");
    };
    assert_eq!((map.width, map.height, map.frames), (64, 48, 24));
    assert_eq!(map.codec, "ffv1");
    assert_eq!(film.jobs()[0].est_cost.usd, Usd::from_cents(4));
    for file in files_under(bundles) {
        let bytes = std::fs::read(&file).unwrap();
        let mut windows = bytes.windows(link.len());
        assert!(!windows.any(|w| w == link.as_bytes()), "{file:?}");
    }
}

#[test]
fn an_imported_video_is_mapped_once_the_user_agrees_in_process() {
    let vendor = Loopback::replay([Recording::load("fal/video_mapped")]);
    in_process(vendor, an_imported_video_is_mapped_once_the_user_agrees);
}

#[test]
fn an_imported_video_is_mapped_once_the_user_agrees_over_json_rpc() {
    let vendor = Loopback::replay([Recording::load("fal/video_mapped")]);
    over_json_rpc(vendor, an_imported_video_is_mapped_once_the_user_agrees);
}

/// The real writer, on a disk that has no room for a map while it is full.
struct Disk {
    is_full: Arc<AtomicBool>,
}

impl MediaWriter for Disk {
    fn create(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        Writer::new().create(file, encoding)
    }

    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        if self.is_full.load(Ordering::SeqCst) {
            let reason = "no space left".to_owned();
            return Err(MediaError::Encode { reason });
        }
        Writer::new().create_timed(file, encoding, end)
    }

    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError> {
        Writer::new().write_still(file, frame)
    }
}

/// The only Job, once it is as `wanted`.
fn job_once(film: &mut Film<'_>, wanted: impl Fn(&JobRecord) -> bool) -> JobRecord {
    let since = Instant::now();
    loop {
        if let Some(job) = film.jobs().into_iter().find(&wanted) {
            return job;
        }
        assert!(since.elapsed() < Duration::from_secs(60), "it never is");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn has_the_map(film: &mut Film<'_>) {
    assert_eq!(film.takes(), 1);
    let [job] = &film.jobs()[..] else {
        panic!("expected one Job");
    };
    assert_eq!(job.state, JobState::Succeeded);
    assert_eq!(job.error, None);
}

/// The map is paid for and fal still has it. So its Job goes on waiting, and
/// the map is fetched again once there is room for it: by the same engine, or
/// by the next one that opens the project.
fn a_map_there_is_no_room_for_is_fetched_later(by_the_next_engine: bool) {
    let vendor = Loopback::replay([Recording::load("fal/video_mapped")]);
    let port = vendor.port();
    let at_vendor = |config: &mut AppConfig| config.providers.loopback_port = Some(port);
    let is_full = Arc::new(AtomicBool::new(true));
    let disk = Disk {
        is_full: is_full.clone(),
    };
    let root = TestRoot::with(at_vendor, |services| services.media_writer = Arc::new(disk));
    let mut studio = InProcess::new(&root.engine);
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(&mut studio, root.bundles(), 24, (1920, 1080));
    let asset = film.import(&footage());
    let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
    let depth = film.add("depth_map", []);
    film.connect((source, "media"), (depth, "media"));
    film.pin(depth, DEPTH_ENDPOINT);
    film.set_output(depth);
    let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
        panic!("expected to be asked");
    };
    let accepted = RunAcceptance {
        items: needs,
        ..RunAcceptance::default()
    };

    film.start(Some(accepted)).unwrap();
    let job = job_once(&mut film, |job| job.error.is_some());

    assert_eq!(job.state, JobState::Submitted, "{job:?}");
    let why = job.error.unwrap().reason;
    assert!(why.contains("the depth map can't be written"), "{why}");
    assert!(why.contains("no space left"), "{why}");

    if by_the_next_engine {
        let shot = film.shot;
        let root = root.restart_with(at_vendor);
        let mut studio = InProcess::new(&root.engine);
        let (project, _) = root
            .open(&root.bundles().join("Lighthouse.studio"))
            .unwrap();
        studio.request(Request::new(set("fal", KEY))).unwrap();
        studio.watch(project);
        let mut film = Film {
            studio: &mut studio,
            project,
            shot,
            owner: shot.into(),
        };
        job_once(&mut film, |job| job.state == JobState::Succeeded);
        assert_eq!(film.takes(), 0, "its Run went with the engine");
        assert_eq!(film.run(), RunOutcome::Succeeded);
        has_the_map(&mut film);
    } else {
        is_full.store(false, Ordering::SeqCst);
        assert_eq!(film.finish().0, RunOutcome::Succeeded, "it waited");
        has_the_map(&mut film);
    }
    // Which there is only one of.
    sent(&vendor, "POST", DEPTH_ENDPOINT);
}

#[test]
fn a_map_there_is_no_room_for_is_fetched_once_there_is() {
    a_map_there_is_no_room_for_is_fetched_later(false);
}

#[test]
fn a_map_there_is_no_room_for_is_fetched_by_the_next_engine() {
    a_map_there_is_no_room_for_is_fetched_later(true);
}

/// The input was called `image` before the Node took videos. A project from
/// then opens with that wire, and compile says what to connect instead.
#[test]
fn a_project_that_feeds_the_old_input_opens_and_says_what_is_missing() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let asset = ParamValue::Asset(root.import(project, picture()));
    let source = root.add_node(project, shot, "asset_source", [("asset", asset)]);
    let depth = root.add_node(project, shot, "depth_map", []);
    root.connect(project, shot, (source, "media"), (depth, "image"));
    root.set_output(project, shot, depth);
    let root = root.restart();

    let (project, _) = root.open(&bundle).unwrap();

    let compile = || {
        root.send(Command::Compile {
            project,
            owner: shot.into(),
        })
    };
    let Err(Error::GraphInvalid { errors, .. }) = compile() else {
        panic!("it has an input that nothing feeds");
    };
    let port = |port: &str| port.to_owned();
    let unfed = CompileError::UnconnectedInput {
        node: depth,
        port: port("media"),
    };
    let unknown = CompileError::UnknownInput {
        node: depth,
        port: port("image"),
    };
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors.contains(&unfed) && errors.contains(&unknown));

    root.apply(Command::Disconnect {
        project,
        owner: shot.into(),
        from: PortRef::new(source, "media"),
        to: PortRef::new(depth, "image"),
    })
    .unwrap();
    root.connect(project, shot, (source, "media"), (depth, "media"));
    assert!(compile().is_ok());
}

/// Whether the map of a video is made here or on fal is up to the policy.
/// That of an image is made here: fal has no Model for one that this app can
/// use.
#[test]
fn the_policy_chooses_between_this_machine_and_fal_for_videos_alone() {
    let root = TestRoot::new();
    root.send(set("fal", KEY)).unwrap();
    let (project, _, _) = root.create("Pilot", "");
    let long = root.dir().join("long.mkv");
    film(&long, VideoCodec::Ffv1, (16, 16), &every(10, 2401), 24_010);
    let root = &root;
    let mapped = |file: &Path| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let asset = ParamValue::Asset(root.import(project, file.to_owned()));
        let source = root.add_node(project, shot, "asset_source", [("asset", asset)]);
        let depth = root.add_node(project, shot, "depth_map", []);
        root.connect(project, shot, (source, "media"), (depth, "media"));
        root.set_output(project, shot, depth);
        move |policy| {
            root.apply(Command::SetRoutingPolicy { project, policy })
                .unwrap();
            let Ok(Reply::Compiled { dag, .. }) = root.send(Command::Compile {
                project,
                owner: shot.into(),
            }) else {
                panic!("it doesn't compile");
            };
            let node = dag.nodes.into_iter().find(|node| node.id == depth).unwrap();
            let on_fal = |r: &studio_core::Rejection| r.endpoint.0 == DEPTH_ENDPOINT;
            let why = node.rejected.into_iter().find(on_fal).map(|r| r.reason);
            (node.endpoint.unwrap().id.0, why)
        }
    };
    let favouring = |preset| RoutingPolicy {
        preset,
        ..RoutingPolicy::default()
    };
    let here = DEPTH_ANYTHING_V2_SMALL.to_owned();
    let (video, image, long) = (mapped(&footage()), mapped(&picture()), mapped(&long));

    assert_eq!(
        video(favouring(RoutingPreset::Economy)),
        (here.clone(), None)
    );
    assert_eq!(
        video(favouring(RoutingPreset::Balanced)),
        (here.clone(), None)
    );
    let best = video(favouring(RoutingPreset::Quality));
    assert_eq!(best, (DEPTH_ENDPOINT.to_owned(), None));
    let (chosen, why) = video(RoutingPolicy {
        reach: Reach::LocalOnly,
        ..favouring(RoutingPreset::Quality)
    });
    assert_eq!(chosen, here);
    assert!(why.is_some());

    let unmet = |unmet| Some(RejectionReason::LimitUnmet { unmet });
    let (chosen, why) = image(favouring(RoutingPreset::Quality));
    assert_eq!(chosen, here);
    let kind = MediaKind::Image;
    assert_eq!(why, unmet(LimitUnmet::Input { kind }));
    let (chosen, why) = long(favouring(RoutingPreset::Quality));
    assert_eq!(chosen, here);
    let (given, most) = (2401, 2400);
    assert_eq!(why, unmet(LimitUnmet::SourceFrames { given, most }));
}

/// `count` Frames, one each `step` milliseconds.
fn every(step: i64, count: i64) -> Vec<i64> {
    (0..count).map(|index| index * step).collect()
}

/// Films a ramp from black on the left to white on the right, in Frames that
/// start at `starts`, in milliseconds, until `end`.
fn film(file: &Path, codec: VideoCodec, (width, height): (u32, u32), starts: &[i64], end: i64) {
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let encoding = VideoEncoding {
        codec,
        width,
        height,
        frame_rate: Rational::new(1000 * starts.len() as i64, end as u32).unwrap(),
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
    };
    let ramp = (0..width * height).flat_map(|i| [((i % width) * 255 / (width - 1)) as u8; 3]);
    let ramp: Vec<u8> = ramp.collect();
    let mut sink = Writer::new()
        .create_timed(file, &encoding, at(end))
        .unwrap();
    for starts in starts {
        let frame = Frame {
            pts: at(*starts),
            width,
            height,
            format: encoding.format,
            color: encoding.color,
            data: ramp.clone(),
        };
        sink.write_frame(&frame).unwrap();
    }
    sink.finish().unwrap();
}

/// A video whose rate varies, at a size that no codec likes, and a folder to
/// keep it in.
fn odd_video() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("video.mkv");
    let starts = [0, 33, 67, 233, 250, 700];
    film(&file, VideoCodec::Ffv1, (171, 97), &starts, 1000);
    (dir, file)
}

/// A server that has `answer` for the depth map of whatever it is sent.
fn answering(answer: &[u8]) -> Loopback {
    let mut recording = Recording::load("fal/video_mapped");
    let mut exchanges = recording.exchanges.iter_mut();
    let map = exchanges.find(|exchange| exchange.request.url.ends_with(".mp4"));
    map.expect("the map").response.body = Body::of(answer);
    Loopback::replay([recording])
}

/// An answer of `frames` Frames of `size`.
fn ramps(size: (u32, u32), frames: i64) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("answer.webm");
    let starts = every(40, frames);
    film(&file, VideoCodec::Vp9Fine, size, &starts, 40 * frames);
    std::fs::read(file).unwrap()
}

/// fal answers at a rate of its own and in sizes that codecs like. The map
/// has the video's all the same.
#[tokio::test]
async fn a_map_has_the_size_of_its_video_and_a_frame_at_the_time_of_each_of_its_frames() {
    let (_dir, video) = odd_video();
    let (source, filmed) = decode(&video, PixelFormat::Rgb8);
    for size in [(170, 96), (86, 48)] {
        let vendor = answering(&ramps(size, 6));
        let provider = fal(vendor.port());
        let workspace = Workspace::with_inputs(&[&video]);
        let endpoint = endpoint(&*provider, DEPTH_ENDPOINT);

        let statuses = run(&*provider, &endpoint, &depth_of(&video), &workspace).await;

        let [map] = outputs(&statuses).try_into().expect("one map");
        let (spec, made) = decode(&map, PixelFormat::Rgb8);
        assert_eq!(spec, source);
        let times = |frames: &[Frame]| frames.iter().map(|f| f.pts).collect::<Vec<_>>();
        assert_eq!(times(&made), times(&filmed));
        for (map, frame) in made.iter().zip(&filmed) {
            let (map, ramp) = (greys(map), greys(frame));
            let off = map.iter().zip(&ramp).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(6), "{size:?} is off by {off:?}");
        }
        let left = std::fs::read_dir(workspace.dir()).unwrap().count();
        assert_eq!(left, 1, "only the map stays");
    }
}

/// It is paid for, but a map that belongs to other Frames is worse than none.
#[tokio::test]
async fn an_answer_that_is_not_the_map_of_the_video_fails_the_job() {
    let (_dir, video) = odd_video();
    let size = (170, 96);
    for (answer, why) in [
        (ramps(size, 5), "only 5 of the 6 Frames"),
        (ramps(size, 7), "more of the 6 Frames"),
        (ramps((96, 96), 6), "96x96, and the video 171x97"),
        (b"no video".to_vec(), "is no video"),
    ] {
        let vendor = answering(&answer);
        let provider = fal(vendor.port());
        let workspace = Workspace::with_inputs(&[&video]);
        let endpoint = endpoint(&*provider, DEPTH_ENDPOINT);

        let failed: JobFailure =
            failure(&*provider, &endpoint, &depth_of(&video), &workspace).await;

        assert!(failed.reason.contains(why), "{failed}");
        assert!(workspace.is_empty(), "{why}");
    }
}

/// fal would cut the video off and say nothing. Whatever it is known to have
/// when it is routed, its Frames are counted before it leaves this machine.
#[tokio::test]
async fn what_the_model_does_not_take_is_not_uploaded() {
    let vendor = Loopback::replay([]);
    let provider = fal(vendor.port());
    let endpoint = endpoint(&*provider, DEPTH_ENDPOINT);
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long.mkv");
    film(&long, VideoCodec::Ffv1, (16, 16), &every(10, 2401), 24_010);
    let mut miscounted = Workspace::with_inputs(&[&long]);
    let mut request = depth_of(&long);
    let studio_core::JobRequest::DepthEstimation { media } = &mut request else {
        unreachable!("it is one");
    };
    let MediaSpec::Video(spec) = &mut media.spec else {
        panic!("expected a video");
    };
    spec.frames = 2;
    miscounted.workspace.inputs[0].media = media.clone();

    for (request, workspace, why) in [
        (
            depth_of(&long),
            Workspace::with_inputs(&[&long]),
            "at most 2400 Frames, not 2401",
        ),
        (request, miscounted, "at most 2400 Frames, not 2401"),
        (
            depth_of(&picture()),
            Workspace::with_inputs(&[&picture()]),
            "takes a video",
        ),
    ] {
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        let refused = submitted.await.unwrap_err();

        assert!(
            matches!(refused, ProviderError::Unsupported { .. }),
            "{refused:?}"
        );
        assert!(refused.to_string().contains(why), "{refused}");
        assert!(workspace.is_empty());
    }
    assert!(vendor.requests().is_empty());
}

/// A handle comes from a file, which anything may have written.
#[tokio::test]
async fn a_handle_that_describes_no_video_is_no_job() {
    let vendor = Loopback::replay([Recording::load("fal/video_mapped")]);
    let provider = fal(vendor.port());
    let endpoint = endpoint(&*provider, DEPTH_ENDPOINT);
    let workspace = Workspace::with_inputs(&[&footage()]);
    let request = depth_of(&footage());
    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    let job = serde_json::to_value(submitted.await.unwrap()).unwrap();
    let before = vendor.requests().len();
    let zero = serde_json::json!({ "num": 0, "den": 1 });
    assert!(job["state"]["source"].is_object(), "{job}");

    let mut changed = Vec::new();
    for (part, value) in [
        ("width", 0.into()),
        ("height", (1_u32 << 20).into()),
        ("shows", serde_json::json!([])),
        ("shows", serde_json::json!([[4_000_000_000_u32, zero]])),
    ] {
        let mut other = job.clone();
        other["state"]["source"][part] = value;
        changed.push(other);
    }
    let mut without = job.clone();
    without["state"].as_object_mut().unwrap().remove("source");
    changed.push(without);

    for handle in changed {
        let words = handle.to_string();
        let handle: JobHandle = serde_json::from_value(handle).unwrap();
        let polled = provider.poll(&handle, &workspace.workspace).await;
        assert!(
            matches!(polled, Err(ProviderError::UnknownJob { .. })),
            "{words}: {polled:?}"
        );
    }
    assert_eq!(vendor.requests().len(), before, "nothing is asked for it");
}

/// So nobody pays for a map of a part, nor waits for one there is none of.
#[test]
fn only_videos_are_listed_as_what_the_model_takes() {
    let provider = fal(Loopback::nobody());
    let endpoint = endpoint(&*provider, DEPTH_ENDPOINT);

    assert_eq!(endpoint.capabilities, [Capability::DepthEstimation]);
    assert_eq!(endpoint.limits.inputs, [MediaKind::Video]);
    assert_eq!(endpoint.limits.source_frames, Some(2400));
}
