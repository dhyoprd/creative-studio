//! Ticket #125: depth maps on this machine. The Model runs on fixture
//! weights, which are noise in the layout of the real ones, so what it says of
//! an image means nothing; that it is what the publisher's implementation
//! says of the same image with the same weights does.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::TestRoot;
use common::blob;
use common::headless::Headless;
use common::jobs::{Workspace, decode, failure, finish, media, outputs, run};
use common::local::{Local, depth_fixture, depth_manifest, endpoint};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, EngineEvent, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CancelOutcome, ColorMeta, ColorRange, EditRate, FailureKind, Format, Frame, FrameRequest,
    FrameStream, JobPhase, JobRequest, JobStatus, MediaError, MediaReader, MediaSpec, MediaWriter,
    ModelState, NodeId, NodeTypeId, ParamValue, PixelFormat, PortRef, ProjectId, Provider,
    Rational, ShotId, WeightStore, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::local::DEPTH_ANYTHING_V2_SMALL;
use studio_ml::loopback::Loopback;
use studio_ml::weights::fixtures::{self, DEPTH};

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

/// Writes a picture of `width` × `height` that changes from corner to corner.
fn write(file: &Path, format: PixelFormat, width: u32, height: u32) {
    let pixel = |i: u32| {
        let (x, y) = (i % width, i / width);
        let share = |at: u32, of: u32| (at * 255 / of.max(1)) as u8;
        let rgba = [share(x, width), share(y, height), 90, share(x, width)];
        rgba.into_iter()
            .take(if format == PixelFormat::Rgba8 { 4 } else { 3 })
    };
    let still = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: (0..width * height).flat_map(pixel).collect(),
    };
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

#[tokio::test]
async fn without_its_weights_a_job_fails_and_says_how_to_get_them() {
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
                .contains(&JobPhase::WaitingForSlot)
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

/// Runs the Shot, and returns every event of the Run.
fn run_shot(studio: &mut dyn Studio, project: ProjectId, shot: ShotId) -> Vec<Event> {
    let command = Command::Run {
        project,
        shot,
        targets: None,
        acceptance: None,
    };
    send(studio, command);
    let mut seen = Vec::new();
    while !matches!(seen.last(), Some(Event::RunFinished { .. })) {
        seen.push(studio.next_event());
    }
    seen
}

fn send(studio: &mut dyn Studio, command: Command) -> Reply {
    studio.request(Request::new(command)).unwrap()
}

/// How `node` finished in the Run of `events`.
fn outcome(events: &[Event], node: NodeId) -> &NodeOutcome {
    let finished = events.iter().find_map(|event| match event {
        Event::NodeFinished {
            node: n, outcome, ..
        } if *n == node => Some(outcome),
        _ => None,
    });
    finished.expect("the Node finished")
}

/// A client maps the depth of an imported image: it is told that the Model is
/// missing, downloads it, gets the map, and gets it from the cache after that.
/// It sets no Provider Key and accepts nothing, though the image is the user's
/// own: it stays on this machine, and the Job is free.
fn walk(studio: &mut dyn Studio, bundles: &Path) {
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
    let path = depth_fixture("image.png");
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
            shot,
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
            shot,
            from: PortRef::new(image, "media"),
            to: PortRef::new(depth, "image"),
        },
        Command::SetOutputNode {
            project,
            shot,
            node: depth,
            output: true,
        },
        Command::PinEndpoint {
            project,
            shot,
            node: depth,
            endpoint: Some(depth_manifest().endpoint),
        },
    ] {
        send(studio, command);
    }

    let events = run_shot(studio, project, shot);
    let NodeOutcome::Failed {
        reason,
        failure,
        tried,
        missed,
    } = outcome(&events, depth)
    else {
        panic!("it ran without its weights: {events:#?}");
    };
    assert_eq!(*failure, Some(FailureKind::NotDownloaded));
    assert!(
        tried.is_empty() && missed.is_empty(),
        "it goes nowhere else"
    );
    assert!(reason.contains(DEPTH), "{reason}");

    send(
        studio,
        Command::DownloadModel {
            endpoint: depth_manifest().endpoint,
            accept_licences: false,
        },
    );
    loop {
        if let EngineEvent::ModelUpdated { status } = studio.next_engine_event()
            && status.state == ModelState::Downloaded
        {
            break;
        }
    }
    let events = run_shot(studio, project, shot);
    assert_eq!(outcome(&events, depth), &NodeOutcome::Executed);
    let Some(Event::RunFinished {
        outcome: RunOutcome::Succeeded,
        take: Some(take),
        ..
    }) = events.last()
    else {
        panic!("expected a Take, got {events:#?}");
    };
    let Reply::Snapshot { snapshot } = send(studio, Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    let takes = &snapshot.project.storyboard.shot(shot).unwrap().takes;
    let take = takes.iter().find(|t| t.id == *take).expect("the Take");
    let assets = &snapshot.project.assets;
    let made = assets.iter().find(|a| a.id == take.outputs[0].asset);
    let made = blob(&bundle, &made.expect("the map").blob.to_hex());
    let near = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 1);
    let (map, expected) = (
        decode(&made, PixelFormat::Rgb8),
        decode(&depth_fixture("expected.png"), PixelFormat::Rgb8),
    );
    assert_eq!(map.1[0].data.len(), expected.1[0].data.len());
    assert!(near(&map.1[0].data, &expected.1[0].data));

    let again = run_shot(studio, project, shot);
    assert_eq!(outcome(&again, depth), &NodeOutcome::DiskHit);
}

#[test]
fn a_depth_map_node_runs_on_downloaded_weights_in_process() {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(host.port()));

    walk(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_depth_map_node_runs_on_downloaded_weights_over_json_rpc() {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    let dir = tempfile::tempdir().unwrap();
    let engine = Headless::start_with(dir, &["--test-loopback-port", &port]);

    walk(&mut engine.client(), &engine.bundles());
}
