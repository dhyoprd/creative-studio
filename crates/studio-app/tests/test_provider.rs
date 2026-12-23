//! What the deterministic test Provider promises beyond the `Provider`
//! contract: its output decodes to its generator's frames bit for bit, it
//! reports exactly the configured progress steps over the configured
//! latency, and every frame's stamp survives AV1 and VP9 compression.

mod common;

use std::time::{Duration, Instant};

use common::jobs::{Workspace, decode, finish, outputs, run};
use studio_core::{
    CancelOutcome, EditRate, Format, JobOutput, JobPhase, JobRequest, JobStatus, MediaWriter,
    PixelFormat, Provider, ProviderError, Rational, Value, VideoCodec, VideoEncoding,
};
use studio_media::Writer;
use studio_ml::TestProviderConfig;
use studio_ml::test_provider::{
    ANALYSE_MARKER, Frames, LOSE_ANSWER_MARKER, PREVIEW_MARKER, Stamp, TestProvider, read_stamp,
};

fn request(width: u32, height: u32, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        prompt: "A lighthouse at dusk".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(width, height).unwrap(),
        rate: EditRate::new(24, 1).unwrap(),
        seed,
    }
}

/// A small request whose prompt holds `marker`.
fn scripted(marker: &str) -> JobRequest {
    JobRequest::TextToVideo {
        prompt: format!("A lighthouse {marker}"),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(128, 96).unwrap(),
        rate: EditRate::new(24, 1).unwrap(),
        seed: 7,
    }
}

fn provider(latency: Duration, progress_steps: u32) -> TestProvider {
    TestProvider::new(TestProviderConfig {
        latency,
        progress_steps,
        forgetful: false,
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
