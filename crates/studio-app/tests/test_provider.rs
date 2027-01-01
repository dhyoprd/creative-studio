//! What the deterministic test Provider promises beyond the `Provider`
//! contract: its output decodes to its generator's frames bit for bit, it
//! reports exactly the configured progress steps over the configured
//! latency, and every frame's stamps survive AV1 and VP9 compression.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::jobs::{Workspace, decode, finish, media, outputs, run};
use studio_core::{
    CancelOutcome, EditRate, EndpointDescriptor, FailureKind, Format, JobOutput, JobPhase,
    JobRequest, JobStatus, MediaSpec, MediaWriter, PixelFormat, Provider, ProviderError, Rational,
    Value, VideoCodec, VideoEncoding,
};
use studio_media::Writer;
use studio_ml::TestProviderConfig;
use studio_ml::test_provider::{
    ANALYSE_MARKER, FAIL_MARKER, Frames, InputStamp, LOSE_ANSWER_MARKER, PREVIEW_MARKER, Stamp,
    TestProvider, charge_marker, read_input_stamp, read_stamp,
};

fn request(width: u32, height: u32, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: "A lighthouse at dusk".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(width, height).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed,
    }
}

/// A small request whose prompt holds `marker`.
fn scripted(marker: &str) -> JobRequest {
    JobRequest::TextToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: format!("A lighthouse {marker}"),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed: 7,
    }
}

fn still_request() -> JobRequest {
    JobRequest::TextToImage {
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: "A lighthouse at dusk".to_owned(),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        seed: 7,
    }
}

/// A request to animate the image in `file`.
fn animate(file: &Path, width: u32, height: u32) -> JobRequest {
    JobRequest::ImageToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        first_image: media(file),
        prompt: "The lamp turns".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(width, height).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed: 7,
    }
}

fn quadrants() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/quadrants.png")
}

/// Its Endpoint for what `request` asks for.
fn endpoint(provider: &TestProvider, request: &JobRequest) -> EndpointDescriptor {
    let mut endpoints = provider.endpoints().into_iter();
    let capability = request.capability();
    endpoints.find(|e| e.offers(capability)).unwrap()
}

fn provider(latency: Duration, progress_steps: u32) -> TestProvider {
    TestProvider::new(TestProviderConfig {
        latency,
        progress_steps,
        ..TestProviderConfig::default()
    })
}

#[tokio::test]
async fn its_output_decodes_to_the_generators_frames_bit_for_bit() {
    let provider = provider(Duration::ZERO, 0);
    let endpoint = provider.endpoints().remove(0);
    let workspace = Workspace::new();
    let request = request(128, 96, 7);

    let outputs = outputs(&run(&provider, &endpoint, &request, &workspace).await);

    assert_eq!(outputs.len(), 1);
    let (_, decoded) = decode(&outputs[0], PixelFormat::Nv12);
    let generated: Vec<_> = Frames::new(&request).unwrap().iter().collect();
    assert_eq!(decoded.len(), generated.len());
    for (index, (decoded, generated)) in decoded.iter().zip(&generated).enumerate() {
        assert!(decoded.data == generated.data, "frame {index} differs");
    }
}

#[tokio::test]
async fn a_still_it_makes_decodes_to_its_generators_frame_bit_for_bit() {
    let provider = provider(Duration::ZERO, 0);
    let workspace = Workspace::new();
    let request = still_request();

    let outputs = outputs(
        &run(
            &provider,
            &endpoint(&provider, &request),
            &request,
            &workspace,
        )
        .await,
    );

    assert_eq!(outputs.len(), 1);
    let (spec, decoded) = decode(&outputs[0], PixelFormat::Rgb8);
    assert!(matches!(spec, MediaSpec::Image(_)), "{spec:?}");
    assert_eq!(decoded.len(), 1);
    assert!(decoded[0].data == Frames::new(&request).unwrap().frame(0).data);
}

#[tokio::test]
async fn a_video_it_animates_shows_which_image_it_was_given() {
    let provider = provider(Duration::ZERO, 0);
    let still = quadrants();
    let workspace = Workspace::with_inputs(&[&still]);
    let request = animate(&still, 128, 96);

    let outputs = outputs(
        &run(
            &provider,
            &endpoint(&provider, &request),
            &request,
            &workspace,
        )
        .await,
    );

    let given = InputStamp::of(&media(&still).blob);
    let (_, decoded) = decode(&outputs[0], PixelFormat::Nv12);
    assert_eq!(decoded.len(), 12);
    for (frame, index) in decoded.iter().zip(0..) {
        assert_eq!(read_input_stamp(frame), Some(given));
        assert_eq!(
            read_stamp(frame),
            Some(Stamp {
                seed: 7,
                frame: index
            })
        );
    }
}

#[tokio::test]
async fn it_refuses_a_request_its_endpoint_or_workspace_does_not_fit() {
    let provider = provider(Duration::ZERO, 0);
    let workspace = Workspace::new();
    let (still, video) = (still_request(), request(128, 96, 7));
    let animated = animate(&quadrants(), 128, 96);
    let submit = async |endpoint, request| {
        let submitted = provider.submit(&endpoint, request, &workspace.workspace);
        submitted.await.expect_err("it must refuse")
    };

    let elsewhere = submit(endpoint(&provider, &still), &video).await;
    assert!(
        matches!(&elsewhere, ProviderError::Unsupported { reason }
            if reason == "test/text-to-image does not offer text_to_video"),
        "{elsewhere:?}"
    );
    let without_its_image = submit(endpoint(&provider, &animated), &animated).await;
    assert_eq!(
        without_its_image.kind(),
        Some(FailureKind::InvalidRequest),
        "{without_its_image:?}"
    );
}

#[tokio::test]
async fn it_reports_the_configured_number_of_progress_steps_then_finishes() {
    let provider = provider(Duration::ZERO, 4);
    let endpoint = provider.endpoints().remove(0);
    let workspace = Workspace::new();

    let statuses = run(&provider, &endpoint, &request(128, 96, 7), &workspace).await;

    let progress: Vec<f32> = statuses[..statuses.len() - 1]
        .iter()
        .map(|status| match status {
            JobStatus::Running { progress } => *progress,
            other => panic!("expected progress, got {other:?}"),
        })
        .collect();
    assert_eq!(progress, [0.0, 0.25, 0.5, 0.75]);
    assert!(matches!(statuses.last(), Some(JobStatus::Succeeded { .. })));
}

#[tokio::test]
async fn a_job_takes_the_configured_latency() {
    let provider = provider(Duration::from_millis(300), 2);
    let endpoint = provider.endpoints().remove(0);
    let workspace = Workspace::new();

    let started = Instant::now();
    run(&provider, &endpoint, &request(128, 96, 7), &workspace).await;

    assert!(
        started.elapsed() >= Duration::from_millis(299),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn it_is_queued_then_running_then_saving_and_uploads_only_inputs() {
    let provider = provider(Duration::ZERO, 2);
    let endpoint = provider.endpoints().remove(0);
    let without = Workspace::new();
    let still = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../studio-media/tests/fixtures/quadrants.png"
    );
    let with = Workspace::with_inputs(&[still.as_ref()]);

    for workspace in [&without, &with] {
        run(&provider, &endpoint, &request(128, 96, 7), workspace).await;
    }

    let mut phases = vec![
        JobPhase::Queued,
        JobPhase::Running,
        JobPhase::Running,
        JobPhase::Saving,
    ];
    assert_eq!(without.reported.phases(), phases);
    phases.insert(0, JobPhase::Uploading);
    assert_eq!(with.reported.phases(), phases);
}

#[tokio::test]
async fn it_honours_a_cancel_without_waiting_out_its_latency() {
    let provider = provider(Duration::from_secs(60), 0);
    let endpoint = provider.endpoints().remove(0);
    let (one, other) = (Workspace::new(), Workspace::new());
    let request = request(128, 96, 7);
    let started = Instant::now();

    let job = provider.submit(&endpoint, &request, &one.workspace).await;
    let job = job.unwrap();
    let (cancelled, statuses) = tokio::join!(provider.cancel(&job), finish(&provider, &job, &one));
    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
    assert_eq!(statuses, [JobStatus::Cancelled]);

    // As a Job this process runs, it also stops when its workspace says so.
    let job = provider.submit(&endpoint, &request, &other.workspace).await;
    let job = job.unwrap();
    other.workspace.cancel.cancel();
    assert_eq!(
        finish(&provider, &job, &other).await,
        [JobStatus::Cancelled]
    );

    assert!(one.is_empty() && other.is_empty());
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[tokio::test]
async fn a_marker_scripts_what_a_job_says_it_cost_however_it_ends() {
    let provider = provider(Duration::ZERO, 0);
    let endpoint = provider.endpoints().remove(0);
    let charged = async |marker: &str| {
        let workspace = Workspace::new();
        run(&provider, &endpoint, &scripted(marker), &workspace).await;
        workspace.reported.charges()
    };

    assert_eq!(charged(&charge_marker(0.07)).await, [0.07]);
    let failing = format!("{}{FAIL_MARKER}", charge_marker(0.0));
    assert_eq!(charged(&failing).await, [0.0]);
    assert_eq!(charged(&charge_marker(-1.5)).await, [-1.5], "as it is");
    assert!(charged("").await.is_empty(), "it says nothing unasked");
}

#[tokio::test]
async fn markers_script_a_preview_an_analysis_and_a_lost_answer() {
    let provider = provider(Duration::ZERO, 0);
    let endpoint = provider.endpoints().remove(0);
    let workspace = Workspace::new();

    let previewed = scripted(PREVIEW_MARKER);
    run(&provider, &endpoint, &previewed, &workspace).await;
    assert!(workspace.reported.previews() == [Frames::new(&previewed).unwrap().frame(0)]);

    let analysed = run(&provider, &endpoint, &scripted(ANALYSE_MARKER), &workspace).await;
    let Some(JobStatus::Succeeded { outputs }) = analysed.last() else {
        panic!("expected success, got {analysed:?}");
    };
    assert!(matches!(outputs[0], JobOutput::File(_)));
    assert_eq!(
        outputs[1..],
        [JobOutput::Value(Value::Text("12 frames".to_owned()))]
    );

    let lost = provider
        .submit(
            &endpoint,
            &scripted(LOSE_ANSWER_MARKER),
            &workspace.workspace,
        )
        .await;
    assert!(
        matches!(&lost, Err(error @ ProviderError::Unanswered { .. }) if error.kind().is_none()),
        "{lost:?}"
    );
}

/// The frames, encoded as `codec` in WebM and decoded in `format`.
fn through(codec: VideoCodec, generated: &Frames, format: PixelFormat) -> Vec<studio_core::Frame> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.webm");
    let encoding = VideoEncoding {
        codec,
        ..generated.encoding()
    };
    let mut sink = Writer::new().create(&file, &encoding).unwrap();
    for frame in generated.iter() {
        sink.write_frame(&frame).unwrap();
    }
    sink.finish().unwrap();
    decode(&file, format).1
}

#[test]
fn every_frames_stamp_reads_back_after_av1_and_vp9() {
    // A small frame, and the M1 primary Format.
    for (width, height) in [(128, 96), (1080, 1920)] {
        let seed = 0xfeed_f00d_1234_5678;
        let generated = Frames::new(&request(width, height, seed)).unwrap();
        for codec in [VideoCodec::Av1, VideoCodec::Vp9] {
            for format in [PixelFormat::Nv12, PixelFormat::Rgba8] {
                let decoded = through(codec, &generated, format);

                assert_eq!(decoded.len(), generated.len() as usize);
                for (index, frame) in decoded.iter().enumerate() {
                    assert_eq!(
                        read_stamp(frame),
                        Some(Stamp {
                            seed,
                            frame: index as u32
                        }),
                        "{width}x{height} {codec:?} as {format:?}, frame {index}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_frames_input_stamp_reads_back_after_av1_and_vp9() {
    let still = quadrants();
    let given = InputStamp::of(&media(&still).blob);
    for (width, height) in [(128, 96), (1080, 1920)] {
        let generated = Frames::new(&animate(&still, width, height)).unwrap();
        for codec in [VideoCodec::Av1, VideoCodec::Vp9] {
            for format in [PixelFormat::Nv12, PixelFormat::Rgba8] {
                for (index, frame) in through(codec, &generated, format).iter().enumerate() {
                    let at = format!("{width}x{height} {codec:?} as {format:?}, frame {index}");
                    assert_eq!(read_input_stamp(frame), Some(given), "{at}");
                    let stamp = read_stamp(frame).map(|stamp| stamp.frame);
                    assert_eq!(stamp, Some(index as u32), "{at}");
                }
            }
        }
    }
}
