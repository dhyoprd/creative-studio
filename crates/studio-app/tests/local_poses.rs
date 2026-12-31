//! Ticket #130: Pose Tracks on this machine. The Models run on fixture
//! weights: one takes a blue light for a person, the other's keypoints are
//! noise. So what they say means nothing; that it is what DWPose's own code
//! says of the same picture with the same weights does.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::film::Film;
use common::jobs::{Workspace, decode, failure, made, media, run};
use common::local::{Local, endpoint, ml_fixture};
use common::studio::InProcess;
use common::videos::{Endless, film, until_asked_for};
use studio_app::nodes::POSE;
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, CancelSignal, ColorMeta, ColorRange, CompileError, Error, FailureKind, Frame,
    JobOutput, JobPhase, JobRequest, JobStatus, Keypoint, MediaRef, MediaSpec, MediaWriter, NodeId,
    ParamValue, PixelFormat, Pose, PoseTrack, Provider, Rational, RunAcceptance, RunNeed, Value,
    YuvMatrix,
};
use studio_media::Writer;
use studio_ml::local::DWPOSE;
use studio_ml::loopback::Loopback;
use studio_ml::weights::fixtures::{self, pose_manifest};

/// The side of a light, in a scene at its smallest.
const LIGHT: u32 = 32;
/// The size of a scene, in lights.
const SCENE: u32 = 20;

fn drawing() -> PathBuf {
    ml_fixture("pose/image.png")
}

/// The Pose Track of the image or video in `file`, by the Endpoint `id`.
async fn poses(local: &Local, id: &str, file: &Path) -> PoseTrack {
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[file]);
    let request = JobRequest::PoseEstimation { media: media(file) };
    let endpoint = endpoint(&*provider, id);
    let statuses = run(&*provider, &endpoint, &request, &workspace).await;
    assert!(workspace.is_empty(), "it is no file");
    match made(&statuses) {
        [JobOutput::Value(Value::PoseTrack(track))] => track.clone(),
        other => panic!("expected a Pose Track, got {other:?}"),
    }
}

fn keypoints(pose: &Pose) -> impl Iterator<Item = &Keypoint> {
    let parts = [pose.body(), pose.feet(), pose.face()];
    let hands = [pose.left_hand(), pose.right_hand()];
    parts.into_iter().chain(hands).flatten()
}

/// A dark square with a blue light at each of `places`, in lights from the
/// top left. Each is a little weaker than the one before. `scale` times as
/// large as the detector's own picture.
fn scene(scale: u32, places: &[(u32, u32)]) -> Frame {
    let light = LIGHT * scale;
    let side = SCENE * light;
    let pixel = |index: u32| {
        let place = (index % side / light, index / side / light);
        match places.iter().position(|&at| at == place) {
            Some(nth) => [0, 0, 255 - 8 * nth as u8],
            None => [40; 3],
        }
    };
    Frame {
        pts: Rational::ZERO,
        width: side,
        height: side,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: (0..side * side).flat_map(pixel).collect(),
    }
}

/// Which light `pose` is of. Its keypoints are noise around the middle of the
/// person.
fn light(pose: &Pose) -> (u32, u32) {
    let middle = |along: fn(&Keypoint) -> f32| {
        let sum: f32 = keypoints(pose).map(along).sum();
        (sum / Pose::KEYPOINTS as f32 * SCENE as f32) as u32
    };
    (middle(|k| k.at.x.share()), middle(|k| k.at.y.share()))
}

/// Fails unless `track` has the same people as `expected`, each keypoint no
/// further from its place than `off` in the size of the picture, and as sure.
/// Where one of which `expected` is less than `least` sure is doesn't matter.
#[track_caller]
fn assert_alike(track: &PoseTrack, expected: &PoseTrack, off: f32, least: f32) {
    let (track, expected) = (track.frames(), expected.frames());
    assert_eq!(track.len(), expected.len());
    for (made, expected) in track.iter().zip(expected) {
        assert_eq!(made.pts, expected.pts);
        assert_eq!(made.people.len(), expected.people.len());
        for (person, (made, expected)) in made.people.iter().zip(&expected.people).enumerate() {
            let pairs = keypoints(made).zip(keypoints(expected));
            let far = pairs.filter(|(made, expected)| {
                let x = (made.at.x.share() - expected.at.x.share()).abs();
                let y = (made.at.y.share() - expected.at.y.share()).abs();
                let sure = (made.confidence.share() - expected.confidence.share()).abs();
                sure > 0.01 || expected.confidence.share() >= least && x.max(y) > off
            });
            let far: Vec<_> = far.collect();
            assert!(far.is_empty(), "person {person}: {far:?}");
        }
    }
}

fn read(track: &Path) -> PoseTrack {
    serde_json::from_slice(&std::fs::read(track).unwrap()).unwrap()
}

/// `reference/dwpose.py` made the expected poses with the publisher's own
/// code. A wrong order of the colours, a wrong scale or a keypoint in
/// another's place is off by far more.
#[tokio::test]
async fn it_finds_the_poses_the_publishers_code_finds() {
    let made = poses(&Local::with_pose_estimation(), fixtures::POSE, &drawing()).await;

    assert_eq!(made.frames()[0].people.len(), 2);
    // Two of the places the Model tells apart.
    let off = 0.005;
    assert_alike(&made, &read(&ml_fixture("pose/expected.json")), off, 0.0);
}

#[tokio::test]
async fn a_video_gives_the_poses_of_each_frame_at_its_time() {
    let local = Local::with_pose_estimation();
    let file = local.dir.path().join("film.mkv");
    let places = [
        vec![(4, 8)],
        vec![(14, 10)],
        // Nobody, so no pose: not one of the whole Frame.
        vec![],
        vec![(4, 8), (14, 10)],
    ];
    film(&file, places.iter().map(|at| scene(1, at)).collect());

    let found = poses(&local, fixtures::POSE, &file).await;

    // The file keeps times to the millisecond.
    let decoded = decode(&file, PixelFormat::Rgb8).1;
    let times: Vec<_> = decoded.iter().map(|frame| frame.pts).collect();
    let seen: Vec<_> = found.frames().iter().map(|frame| frame.pts).collect();
    assert_eq!(seen, times);
    let people = found.frames().iter().map(|frame| &frame.people);
    let lights: Vec<Vec<_>> = people
        .map(|people| people.iter().map(light).collect())
        .collect();
    assert_eq!(lights, places);
}

#[tokio::test]
async fn a_picture_of_any_size_has_its_people_in_the_same_places() {
    let local = Local::with_pose_estimation();
    let places = [(4, 8), (14, 10)];
    let mut found = Vec::new();
    for scale in [1, 4] {
        let file = local.dir.path().join(format!("{scale}.png"));
        Writer::new()
            .write_still(&file, &scene(scale, &places))
            .unwrap();
        found.push(poses(&local, fixtures::POSE, &file).await);
    }

    assert_alike(&found[1], &found[0], 0.005, 0.0);
}

#[tokio::test]
async fn of_a_crowd_it_keeps_the_surest() {
    let local = Local::with_pose_estimation();
    let file = local.dir.path().join("crowd.png");
    let places: Vec<_> = (0..12).map(|n| (3 + n % 4 * 4, 3 + n / 4 * 7)).collect();
    Writer::new()
        .write_still(&file, &scene(1, &places))
        .unwrap();

    let found = poses(&local, fixtures::POSE, &file).await;

    let lights: Vec<_> = found.frames()[0].people.iter().map(light).collect();
    assert_eq!(lights, places[..PoseTrack::MOST_IN_FRAME]);
}

#[tokio::test]
async fn a_video_is_read_frame_by_frame_with_progress_and_stops_when_cancelled() {
    let local = Local::with_pose_estimation();
    let provider = local.provider();
    let file = local.dir.path().join("film.mkv");
    film(&file, vec![scene(1, &[(4, 8)]); 10]);
    let mut workspace = Workspace::with_inputs(&[&file]);
    let asked = Arc::new(AtomicUsize::new(0));
    workspace.workspace.media_reader = Arc::new(Endless {
        asked: asked.clone(),
        ready: 4,
        cancel: workspace.workspace.cancel.clone(),
        scene: scene(1, &[(4, 8)]),
    });
    let endpoint = endpoint(&*provider, fixtures::POSE);
    let request = JobRequest::PoseEstimation {
        media: media(&file),
    };
    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    let job = submitted.await.unwrap();

    // Four of ten Frames, and it waits for the fifth.
    let began = Instant::now();
    loop {
        let status = provider.poll(&job, &workspace.workspace).await.unwrap();
        match status {
            JobStatus::Running { progress: 0.4 } => break,
            JobStatus::Running { progress } if progress < 0.4 => {}
            other => panic!("expected progress, got {other:?}"),
        }
        assert!(began.elapsed() < Duration::from_secs(60), "never so far");
    }
    until_asked_for(5, &asked).await;
    let cancelled = provider.cancel(&job).await;

    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
    // It asked for none after that.
    assert_eq!(asked.load(Ordering::SeqCst), 5);
    assert_eq!(workspace.reported.phases(), [JobPhase::Running]);
}

/// Routing says so before the Run, by the Endpoint's limits. A Job that comes
/// all the same is refused too.
#[tokio::test]
async fn a_video_with_too_many_frames_is_refused_before_it_is_read() {
    let local = Local::with_pose_estimation();
    let provider = local.provider();
    let file = local.dir.path().join("film.mkv");
    film(&file, vec![scene(1, &[])]);
    let mut workspace = Workspace::with_inputs(&[&file]);
    let MediaRef { blob, spec } = media(&file);
    let MediaSpec::Video(mut long) = spec else {
        panic!("it is a video");
    };
    long.frames = PoseTrack::MOST_FRAMES as u64 + 1;
    let long = MediaRef {
        blob,
        spec: MediaSpec::Video(long),
    };
    workspace.workspace.inputs[0].media = long.clone();
    let asked = Arc::new(AtomicUsize::new(0));
    workspace.workspace.media_reader = Arc::new(Endless {
        asked: asked.clone(),
        ready: 0,
        cancel: CancelSignal::default(),
        scene: scene(1, &[]),
    });
    let endpoint = endpoint(&*provider, fixtures::POSE);
    let most = PoseTrack::MOST_FRAMES as u64;
    assert_eq!(endpoint.limits.source_frames, Some(most));
    let request = JobRequest::PoseEstimation { media: long };

    let failed = failure(&*provider, &endpoint, &request, &workspace).await;

    assert_eq!(failed.kind, Some(FailureKind::InvalidRequest));
    assert!(failed.reason.contains("3600 Frames"), "{failed}");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// Runs `node` alone, agreeing to `needs`, and returns how the Run and the
/// Node in it ended.
fn run_alone(shot: &mut Film, node: NodeId, needs: &[RunNeed]) -> (RunOutcome, NodeOutcome) {
    shot.send(Command::Run {
        project: shot.project,
        owner: shot.shot.into(),
        targets: Some(vec![node]),
        acceptance: Some(RunAcceptance {
            items: needs.to_vec(),
            ..RunAcceptance::default()
        }),
    });
    let mut of_node = None;
    loop {
        match shot.studio.next_event() {
            Event::NodeFinished {
                node: finished,
                outcome,
                ..
            } if finished == node => of_node = Some(outcome),
            Event::RunFinished { outcome, take, .. } => {
                assert_eq!(take, None, "it has no Output Node");
                return (outcome, of_node.expect("the Node finished"));
            }
            _ => {}
        }
    }
}

/// No Output Node can deliver a Pose Track, so the Node runs when it is asked
/// for. What it finds is cached as any other result.
#[test]
fn a_pose_node_runs_alone_and_is_cached_but_delivers_nothing() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));
    let mut studio = InProcess::new(&root.engine);
    let mut shot = Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let asset = shot.import(&drawing());
    let source = shot.add("asset_source", [("asset", ParamValue::Asset(asset))]);
    let pose = shot.add(POSE, []);
    shot.connect((source, "media"), (pose, "media"));
    shot.pin(pose, fixtures::POSE);
    let manifest = pose_manifest();
    let size = manifest.size();
    let needs = [RunNeed::Download { manifest, size }];

    let first = run_alone(&mut shot, pose, &needs);
    let again = run_alone(&mut shot, pose, &[]);
    shot.set_output(pose);
    let compiled = shot.studio.request(Request::new(Command::Compile {
        project: shot.project,
        owner: shot.shot.into(),
    }));

    assert_eq!(first, (RunOutcome::Succeeded, NodeOutcome::Executed));
    assert_eq!(again, (RunOutcome::Succeeded, NodeOutcome::DiskHit));
    let Err(Error::GraphInvalid { errors, .. }) = compiled else {
        panic!("a Pose Track is no deliverable");
    };
    assert_eq!(errors, [CompileError::OutputNodeNotMedia { node: pose }]);
    assert_eq!(shot.takes(), 0);
    let Reply::Jobs { jobs, .. } = shot.send(Command::ListJobs {
        project: shot.project,
    }) else {
        panic!("expected Jobs");
    };
    assert_eq!(jobs.len(), 1);
}

/// `studio-ml/reference/README.md` says how to run it.
#[tokio::test]
#[ignore = "needs DWPose's real weights, which are too large for CI"]
async fn with_its_real_weights_it_says_what_the_publishers_code_says() {
    let file = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let expected = read(&file("DWPOSE_EXPECTED"));
    let weights = [file("DWPOSE_DETECTOR"), file("DWPOSE_POSE")];
    let local = Local::with_files(DWPOSE, &[&weights[0], &weights[1]]);

    let began = Instant::now();
    let made = poses(&local, DWPOSE, &ml_fixture("rembrandt.png")).await;
    println!("{:?} in {:?}", made, began.elapsed());

    // Where it isn't sure, a rounding moves a keypoint far.
    assert_alike(&made, &expected, 0.005, 0.3);
}
