//! What the deterministic test Provider promises beyond the `Provider`
//! contract: its output decodes to its generator's frames bit for bit, it
//! reports exactly the configured progress steps over the configured
//! latency, and every frame's stamp survives AV1 and VP9 compression.

mod common;

use std::time::{Duration, Instant};

use common::jobs::{Workspace, decode, outputs, run};
use studio_core::{
    EditRate, Format, JobRequest, JobStatus, MediaWriter, PixelFormat, Provider, Rational,
    VideoCodec, VideoEncoding,
};
use studio_media::Writer;
use studio_ml::TestProviderConfig;
use studio_ml::test_provider::{Frames, Stamp, TestProvider, read_stamp};

fn request(width: u32, height: u32, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        prompt: "A lighthouse at dusk".to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(width, height).unwrap(),
        rate: EditRate::new(24, 1).unwrap(),
        seed,
    }
}

fn provider(latency: Duration, progress_steps: u32) -> TestProvider {
    TestProvider::new(TestProviderConfig {
        latency,
        progress_steps,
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
