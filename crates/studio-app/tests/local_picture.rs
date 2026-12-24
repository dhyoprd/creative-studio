//! Ticket #127: pictures on this machine. The Model runs on fixture weights,
//! which are noise in the layout of the real ones, so its pictures show
//! nothing; that they are what the publisher's implementation makes of the
//! same prompt, noise and weights does. The parts one by one are compared in
//! `studio-ml`, `src/local/z_image.rs`.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::TestRoot;
use common::jobs::{Workspace, decode, outputs, run};
use common::local::{Local, endpoint, fixture, picture_manifest};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    CancelSignal, Capability, DeviceTier, EditRate, EndpointId, Format, Frame, FrameStreamId,
    JobPhase, JobRequest, JobStatus, PixelFormat, PreviewSink, Provider, ProviderError,
    RejectionReason,
};
use studio_ml::local::{Devices, Z_IMAGE_TURBO};
use studio_ml::weights::fixtures::{Z_IMAGE, Z_IMAGE_Q4, Z_IMAGE_Q8, Z_IMAGES};

fn picture_of(prompt: &str, (width, height): (u32, u32), seed: u64) -> JobRequest {
    JobRequest::TextToImage {
        prompt: prompt.to_owned(),
        frame_size: Format::new(width, height).unwrap(),
        resolution: None,
        seed,
    }
}

fn pictures() -> Local {
    Local::with(&picture_manifest(Z_IMAGE))
}

/// The one picture in `file`.
fn picture(file: &Path) -> Frame {
    let (_, mut frames) = decode(file, PixelFormat::Rgb8);
    assert_eq!(frames.len(), 1);
    frames.remove(0)
}

/// Fails unless a picture that `build` makes on `devices` has no sample that is
/// more than `levels` from what the publisher's implementation makes of the
/// numbers that its weights stand for.
async fn assert_as_the_publishers(build: &str, devices: Devices, levels: u8) {
    let local = Local::with(&picture_manifest(build));
    let provider = local.provider_on(devices);
    let request = picture_of("a house in the light", (112, 80), 7);
    let endpoint = endpoint(&*provider, build);
    let mut pictures = Vec::new();
    // The second time the parts are there already.
    for _ in 0..2 {
        let workspace = Workspace::new();
        let made = outputs(&run(&*provider, &endpoint, &request, &workspace).await);
        assert_eq!(workspace.reported.previews().len(), 3);
        pictures.push(picture(&made[0]));
    }

    assert!(pictures[0].data == pictures[1].data, "it repeats itself");
    let made = pictures.remove(0);
    let expected = match build {
        Z_IMAGE_Q8 => "expected-q8.png",
        Z_IMAGE_Q4 => "expected-q4.png",
        _ => "expected.png",
    };
    let expected = picture(&fixture("z_image", expected));
    assert_eq!((made.width, made.height), (112, 80));
    assert_eq!(made.data.len(), expected.data.len());
    let off = made.data.iter().zip(&expected.data);
    let off = off.map(|(a, b)| a.abs_diff(*b)).max();
    assert!(off <= Some(levels), "{build} is off by {off:?} levels");
}

/// `reference/z_image.py` made the expected picture with the publisher's own
/// pipeline, in 32 bits, of the noise that the seed 7 is here. A quantized
/// build rounds more than its weights on a CPU.
#[tokio::test]
async fn it_makes_the_picture_the_publishers_implementation_makes() {
    for (build, levels) in [(Z_IMAGE, 1), (Z_IMAGE_Q8, 5), (Z_IMAGE_Q4, 5)] {
        assert_as_the_publishers(build, Devices::cpu_only(), levels).await;
    }
}

/// It decodes in bf16 there, and was 3 levels off on an M4. The publisher's own
/// pipeline is 2 off in bf16. A machine without such a GPU has nothing to
/// compare.
#[tokio::test]
async fn on_the_gpu_of_a_mac_it_makes_the_same_but_for_rounding() {
    if let Some(metal) = Devices::metal_only() {
        for build in Z_IMAGES {
            assert_as_the_publishers(build, metal.clone(), 5).await;
        }
    }
}

#[tokio::test]
async fn it_shows_how_the_picture_comes_along_every_other_step() {
    let local = pictures();
    let provider = local.provider();
    let workspace = Workspace::new();
    let request = picture_of("a house in the light", (112, 80), 7);
    let endpoint = endpoint(&*provider, Z_IMAGE);

    let made = outputs(&run(&*provider, &endpoint, &request, &workspace).await);

    let made = picture(&made[0]);
    let previews = workspace.reported.previews();
    let off: Vec<u64> = previews
        .iter()
        .map(|preview| {
            assert_eq!((preview.width, preview.height), (112, 80));
            let samples = preview.data.iter().zip(&made.data);
            samples.map(|(a, b)| u64::from(a.abs_diff(*b))).sum()
        })
        .collect();
    assert_eq!(off.len(), 3, "after the steps 2, 4 and 6 of 8");
    assert!(off[2] < off[0], "they come closer to the picture: {off:?}");
}

#[tokio::test]
async fn a_picture_has_the_size_asked_for_whatever_the_model_works_in() {
    let local = pictures();
    let provider = local.provider();
    let endpoint = endpoint(&*provider, Z_IMAGE);

    for (width, height) in [(100, 60), (16, 16), (2, 120), (128, 128)] {
        let workspace = Workspace::new();
        let request = picture_of("a house", (width, height), 1);

        let made = outputs(&run(&*provider, &endpoint, &request, &workspace).await);

        let made = picture(&made[0]);
        assert_eq!((made.width, made.height), (width, height));
    }

    let workspace = Workspace::new();
    let request = picture_of("a house", (130, 128), 1);
    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    match submitted.await {
        Err(ProviderError::Unsupported { reason }) => {
            assert!(reason.contains("130x128"), "{reason}");
        }
        other => panic!("too large for its memory, got {other:?}"),
    }
}

/// Cancels the Job at the first look at its picture.
struct CancelsAtFirst {
    cancel: CancelSignal,
    shown: AtomicUsize,
}

impl PreviewSink for CancelsAtFirst {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(1)
    }

    fn push(&self, _: FrameStreamId, _: &Frame) {
        self.shown.fetch_add(1, Ordering::SeqCst);
        self.cancel.cancel();
    }
}

#[tokio::test]
async fn a_job_cancelled_between_two_steps_takes_no_other() {
    let local = pictures();
    let provider = local.provider();
    let mut workspace = Workspace::new();
    let previews = Arc::new(CancelsAtFirst {
        cancel: workspace.workspace.cancel.clone(),
        shown: AtomicUsize::new(0),
    });
    workspace.workspace.previews = previews.clone();
    let endpoint = endpoint(&*provider, Z_IMAGE);

    let request = picture_of("a house", (64, 64), 1);
    let statuses = run(&*provider, &endpoint, &request, &workspace).await;

    assert_eq!(statuses.last(), Some(&JobStatus::Cancelled));
    assert_eq!(previews.shown.load(Ordering::SeqCst), 1);
    assert!(workspace.is_empty());
    assert!(!workspace.reported.phases().contains(&JobPhase::Saving));
}

/// The composition of a test has a CPU only, as many machines do.
#[test]
fn the_real_model_says_which_device_it_misses_and_why() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let mut send = |command| studio.request(Request::new(command)).expect("accepted");
    let created = send(Command::CreateProject {
        path: root.bundles().to_owned(),
        name: "Lighthouse".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(1920, 1080).unwrap(),
    });
    let Reply::Opened { project, .. } = created else {
        panic!("expected Opened, got {created:?}");
    };

    let listed = send(Command::ListEndpoints {
        capability: Capability::TextToImage,
        project: Some(project),
    });

    let Reply::Endpoints { rejected, .. } = listed else {
        panic!("expected Endpoints, got {listed:?}");
    };
    let rejected = rejected.expect("a project was given");
    for build in Z_IMAGE_TURBO {
        let ours = EndpointId(build.to_owned());
        let mut reasons = rejected.iter().filter(|r| r.endpoint == ours);
        match reasons.next().map(|rejection| &rejection.reason) {
            Some(RejectionReason::NoDevice {
                needs,
                has,
                unavailable,
            }) => {
                let needs: Vec<_> = needs.iter().map(|need| need.tier).collect();
                assert_eq!(needs, [DeviceTier::Cuda, DeviceTier::Metal]);
                assert_eq!(has.len(), 1);
                assert!(!unavailable.is_empty(), "it says why there are no others");
            }
            other => panic!("expected NoDevice of {build}, got {other:?}"),
        }
    }
}
