//! The `Provider` contract suite (ADR-0004, ADR-0019): what every Provider
//! adapter must do, checked through the core trait alone, with the real
//! `studio-media` writer injected through the Job's workspace. Each check is
//! a function over a [`Subject`]; `contract_suite!` runs them all against one.
//! M3's real adapters, on recorded fixtures, add a line at the bottom.

mod common;

use std::sync::Arc;

use common::jobs::{Workspace, decode, outputs, run};
use studio_core::{
    EditRate, EndpointDescriptor, EndpointId, Format, JobId, JobRequest, JobStatus, MediaReader,
    MediaSpec, PixelFormat, Provider, ProviderError, Rational,
};
use studio_media::{Decoding, Reader};

/// A Provider under test, with requests it must fulfil and one it must fail.
pub struct Subject {
    pub provider: Arc<dyn Provider>,
    pub endpoint: EndpointDescriptor,
    /// A request the Endpoint fulfils.
    pub request: JobRequest,
    /// The same request with another seed.
    pub reseeded: JobRequest,
    /// A request whose Job ends `Failed`.
    pub failing: JobRequest,
}

async fn reaches_a_terminal_status_that_stays(subject: Subject) {
    let workspace = Workspace::new();
    let provider = subject.provider.as_ref();
    let job = provider
        .submit(&subject.endpoint, &subject.request, &workspace.workspace)
        .await
        .unwrap();
    let mut terminal = None;
    for _ in 0..10_000 {
        let status = provider.poll(&job, &workspace.workspace).await.unwrap();
        if status.is_terminal() {
            terminal = Some(status);
            break;
        }
    }
    let terminal = terminal.expect("the Job finishes");

    for _ in 0..3 {
        assert_eq!(
            provider.poll(&job, &workspace.workspace).await.unwrap(),
            terminal
        );
    }
}

async fn reports_progress_from_zero_to_one_never_going_back(subject: Subject) {
    let workspace = Workspace::new();

    let statuses = run(
        subject.provider.as_ref(),
        &subject.endpoint,
        &subject.request,
        &workspace,
    )
    .await;

    let progress: Vec<f32> = statuses
        .iter()
        .filter_map(|status| match status {
            JobStatus::Running { progress } => Some(*progress),
            _ => None,
        })
        .collect();
    assert!(
        progress.iter().all(|p| (0.0..=1.0).contains(p)),
        "{progress:?}"
    );
    assert!(progress.windows(2).all(|w| w[0] <= w[1]), "{progress:?}");
}

async fn outputs_media_written_through_the_media_writer(subject: Subject) {
    let workspace = Workspace::new();
    let JobRequest::TextToVideo {
        duration,
        frame_size,
        rate,
        ..
    } = &subject.request;

    let outputs = outputs(
        &run(
            subject.provider.as_ref(),
            &subject.endpoint,
            &subject.request,
            &workspace,
        )
        .await,
    );

    assert!(!outputs.is_empty());
    for output in outputs {
        assert!(output.starts_with(workspace.dir()), "{}", output.display());
        assert!(
            workspace.writer.created().contains(&output),
            "{} was not written through the MediaWriter",
            output.display()
        );
        let MediaSpec::Video(video) = Reader::new(Decoding::Software).probe(&output).unwrap()
        else {
            panic!("{} is not a video", output.display());
        };
        assert_eq!(
            (video.width, video.height),
            (frame_size.width(), frame_size.height())
        );
        assert_eq!(
            video.frame_rate,
            Rational::new(i64::from(rate.num()), rate.den()).unwrap()
        );
        assert!(video.duration >= *duration, "{video:?}");
    }
}

async fn ends_failed_with_no_output(subject: Subject) {
    let workspace = Workspace::new();

    let statuses = run(
        subject.provider.as_ref(),
        &subject.endpoint,
        &subject.failing,
        &workspace,
    )
    .await;

    assert!(
        matches!(statuses.last(), Some(JobStatus::Failed { .. })),
        "{statuses:?}"
    );
    assert_eq!(std::fs::read_dir(workspace.dir()).unwrap().count(), 0);
}

async fn the_same_request_gives_the_same_frames_and_another_seed_others(subject: Subject) {
    let mut decoded = Vec::new();
    for request in [&subject.request, &subject.request, &subject.reseeded] {
        let workspace = Workspace::new();
        let outputs = outputs(
            &run(
                subject.provider.as_ref(),
                &subject.endpoint,
                request,
                &workspace,
            )
            .await,
        );
        decoded.push(
            outputs
                .iter()
                .map(|output| decode(output, PixelFormat::Nv12).1)
                .collect::<Vec<_>>(),
        );
    }

    assert!(
        decoded[0] == decoded[1],
        "the same request rendered differently"
    );
    assert!(decoded[0] != decoded[2], "another seed rendered the same");
}

async fn refuses_foreign_endpoints_and_unknown_jobs(subject: Subject) {
    let workspace = Workspace::new();
    let foreign = EndpointDescriptor {
        id: EndpointId("elsewhere/text-to-video".to_owned()),
        ..subject.endpoint.clone()
    };
    let provider = subject.provider.as_ref();

    let submitted = provider
        .submit(&foreign, &subject.request, &workspace.workspace)
        .await;
    let polled = provider
        .poll(&JobId("no-such-job".to_owned()), &workspace.workspace)
        .await;

    assert!(matches!(
        submitted,
        Err(ProviderError::UnknownEndpoint { .. })
    ));
    assert!(matches!(polled, Err(ProviderError::UnknownJob { .. })));
}

macro_rules! contract_suite {
    ($name:ident, $subject:expr) => {
        mod $name {
            use super::*;

            #[tokio::test]
            async fn reaches_a_terminal_status_that_stays() {
                super::reaches_a_terminal_status_that_stays($subject).await;
            }

            #[tokio::test]
            async fn reports_progress_from_zero_to_one_never_going_back() {
                super::reports_progress_from_zero_to_one_never_going_back($subject).await;
            }

            #[tokio::test]
            async fn outputs_media_written_through_the_media_writer() {
                super::outputs_media_written_through_the_media_writer($subject).await;
            }

            #[tokio::test]
            async fn ends_failed_with_no_output() {
                super::ends_failed_with_no_output($subject).await;
            }

            #[tokio::test]
            async fn the_same_request_gives_the_same_frames_and_another_seed_others() {
                super::the_same_request_gives_the_same_frames_and_another_seed_others($subject)
                    .await;
            }

            #[tokio::test]
            async fn refuses_foreign_endpoints_and_unknown_jobs() {
                super::refuses_foreign_endpoints_and_unknown_jobs($subject).await;
            }
        }
    };
}

fn text_to_video(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        prompt: prompt.to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(128, 96).unwrap(),
        rate: EditRate::new(24, 1).unwrap(),
        seed,
    }
}

fn test_provider() -> Subject {
    use studio_ml::TestProviderConfig;
    use studio_ml::test_provider::{FAIL_MARKER, TestProvider};

    let provider = Arc::new(TestProvider::new(TestProviderConfig {
        latency: std::time::Duration::from_millis(20),
        progress_steps: 3,
    }));
    let endpoint = provider.endpoints().remove(0);
    Subject {
        provider,
        endpoint,
        request: text_to_video("A lighthouse at dusk", 7),
        reseeded: text_to_video("A lighthouse at dusk", 8),
        failing: text_to_video(&format!("A lighthouse {FAIL_MARKER}"), 7),
    }
}

contract_suite!(the_test_provider, test_provider());
