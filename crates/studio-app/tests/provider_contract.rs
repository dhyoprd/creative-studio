//! The `Provider` contract suite (ADR-0004, ADR-0019): what every Provider
//! adapter must do, checked through the core trait alone, with the real
//! `studio-media` reader and writer injected through the Job's workspace. Each check is
//! a function over a [`Subject`]; `contract_suite!` runs them all against one.
//! M3's real adapters, on recorded fixtures, add a line at the bottom.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::jobs::{Workspace, decode, failure, finish, outputs, run, submit_and_finish};
use studio_core::{
    CancelOutcome, EditRate, EndpointDescriptor, EndpointId, FailureKind, Format, JobHandle, JobId,
    JobPhase, JobRequest, JobStatus, MediaReader, MediaSpec, PixelFormat, Provider, ProviderError,
    Rational,
};
use studio_media::{Decoding, Reader};

/// A Provider under test, with requests it must fulfil and ones it must fail.
pub struct Subject {
    pub provider: Arc<dyn Provider>,
    /// Another instance of the same Provider, with no memory of what
    /// `provider` did, as after a restart.
    pub fresh: Arc<dyn Provider>,
    pub endpoint: EndpointDescriptor,
    /// A request the Endpoint fulfils.
    pub request: JobRequest,
    /// Requests that each differ from `request` in one field.
    pub others: Vec<JobRequest>,
    /// Two media files that `request` can work from, each to other effect.
    pub inputs: [PathBuf; 2],
    /// Requests that fail, at submission or as a Job, each with the kind of
    /// failure it must be: every kind this Provider can meet.
    pub failing: Vec<(JobRequest, Option<FailureKind>)>,
}

async fn reaches_a_terminal_status_that_stays(subject: Subject) {
    let workspace = Workspace::new();
    let provider = subject.provider.as_ref();

    let (job, statuses) =
        submit_and_finish(provider, &subject.endpoint, &subject.request, &workspace).await;

    let terminal = statuses.last().expect("at least one status");
    for _ in 0..3 {
        assert_eq!(
            &provider.poll(&job, &workspace.workspace).await.unwrap(),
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

async fn says_its_phases_and_saves_last(subject: Subject) {
    let workspace = Workspace::new();

    outputs(
        &run(
            subject.provider.as_ref(),
            &subject.endpoint,
            &subject.request,
            &workspace,
        )
        .await,
    );

    let phases = workspace.reported.phases();
    assert!(!phases.is_empty());
    let saving = phases.iter().position(|p| *p == JobPhase::Saving);
    let after = saving.map_or(&[][..], |first| &phases[first..]);
    assert!(after.iter().all(|p| *p == JobPhase::Saving), "{phases:?}");
}

async fn fails_with_the_right_kind_and_no_output(subject: Subject) {
    for (request, kind) in &subject.failing {
        let workspace = Workspace::new();

        let failure = failure(
            subject.provider.as_ref(),
            &subject.endpoint,
            request,
            &workspace,
        )
        .await;

        assert_eq!(failure.kind, *kind, "{request:?}: {failure}");
        assert!(!failure.reason.is_empty(), "{request:?}");
        assert!(workspace.is_empty(), "{request:?}");
    }
}

async fn works_from_its_inputs_and_leaves_them_alone(subject: Subject) {
    let [one, other] = &subject.inputs;
    let before = std::fs::read(one).unwrap();
    let mut decoded = Vec::new();
    for input in [one, one, other] {
        let workspace = Workspace::with_inputs(&[input]);
        let statuses = run(
            subject.provider.as_ref(),
            &subject.endpoint,
            &subject.request,
            &workspace,
        )
        .await;
        let output = outputs(&statuses).remove(0);
        decoded.push(decode(&output, PixelFormat::Nv12).1);
    }

    assert!(
        decoded[0] == decoded[1],
        "the same input made another output"
    );
    assert!(
        decoded[0] != decoded[2],
        "another input made the same output"
    );
    assert!(std::fs::read(one).unwrap() == before, "the input changed");
}

async fn an_input_it_cannot_read_is_an_invalid_request(subject: Subject) {
    let mut workspace = Workspace::with_inputs(&[&subject.inputs[0]]);
    workspace.workspace.inputs[0].file = workspace.dir().join("gone.png");

    let failure = failure(
        subject.provider.as_ref(),
        &subject.endpoint,
        &subject.request,
        &workspace,
    )
    .await;

    assert_eq!(failure.kind, Some(FailureKind::InvalidRequest), "{failure}");
}

/// Another instance finishes and cancels Jobs from their stored handles, or
/// the Provider says it can't resume and knows none of them.
async fn another_instance_carries_on_from_a_stored_handle_or_it_says_it_cannot(subject: Subject) {
    let (provider, fresh) = (subject.provider.as_ref(), subject.fresh.as_ref());
    let mut handles = Vec::new();
    for _ in 0..2 {
        let submitted = Workspace::new();
        let job = provider
            .submit(&subject.endpoint, &subject.request, &submitted.workspace)
            .await
            .expect("submit");
        let stored = serde_json::to_string(&job).unwrap();
        handles.push(serde_json::from_str::<JobHandle>(&stored).unwrap());
    }
    let workspace = Workspace::new();
    assert_eq!(provider.can_resume(), fresh.can_resume());

    if fresh.can_resume() {
        let resumed = outputs(&finish(fresh, &handles[0], &workspace).await);
        assert!(!resumed.is_empty());
        assert!(resumed.iter().all(|file| file.starts_with(workspace.dir())));
        let cancelled = fresh.cancel(&handles[1]).await.unwrap();
        ends_as_the_cancel_said(fresh, &handles[1], cancelled).await;
    } else {
        let polled = fresh.poll(&handles[0], &workspace.workspace).await;
        let cancelled = fresh.cancel(&handles[1]).await;
        assert!(matches!(polled, Err(ProviderError::UnknownJob { .. })));
        assert!(matches!(cancelled, Err(ProviderError::UnknownJob { .. })));
    }
}

/// Polls `job` to its end, which must be what `cancelled` promised.
async fn ends_as_the_cancel_said(
    provider: &dyn Provider,
    job: &JobHandle,
    cancelled: CancelOutcome,
) {
    let workspace = Workspace::new();
    let statuses = finish(provider, job, &workspace).await;
    if cancelled == CancelOutcome::Honoured {
        assert_eq!(statuses, [JobStatus::Cancelled]);
    }
    if statuses.last() == Some(&JobStatus::Cancelled) {
        assert!(workspace.is_empty());
    }
}

async fn a_cancel_says_whether_it_was_honoured(subject: Subject) {
    let provider = subject.provider.as_ref();
    let workspace = Workspace::new();
    let job = provider
        .submit(&subject.endpoint, &subject.request, &workspace.workspace)
        .await
        .expect("submit");

    let cancelled = provider.cancel(&job).await.unwrap();

    ends_as_the_cancel_said(provider, &job, cancelled).await;
}

async fn cancelling_a_finished_job_is_not_honoured_and_changes_nothing(subject: Subject) {
    let provider = subject.provider.as_ref();
    let workspace = Workspace::new();
    let (job, statuses) =
        submit_and_finish(provider, &subject.endpoint, &subject.request, &workspace).await;

    let cancelled = provider.cancel(&job).await.unwrap();

    assert_eq!(cancelled, CancelOutcome::NotHonoured);
    let polled = provider.poll(&job, &workspace.workspace).await.unwrap();
    assert_eq!(Some(&polled), statuses.last());
    assert!(outputs(&statuses).iter().all(|file| file.is_file()));
}

async fn a_cancelled_workspace_stops_the_submission(subject: Subject) {
    let workspace = Workspace::new();
    workspace.workspace.cancel.cancel();

    let submitted = subject
        .provider
        .submit(&subject.endpoint, &subject.request, &workspace.workspace)
        .await;

    assert!(
        matches!(submitted, Err(ProviderError::Cancelled)),
        "{submitted:?}"
    );
}

async fn the_same_request_gives_the_same_frames_and_any_change_others(subject: Subject) {
    let mut decoded = Vec::new();
    let requests = [&subject.request, &subject.request]
        .into_iter()
        .chain(&subject.others);
    for request in requests {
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
    for (other, frames) in subject.others.iter().zip(&decoded[2..]) {
        assert!(&decoded[0] != frames, "{other:?} rendered the same");
    }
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
    let unknown = JobHandle::new(JobId("no-such-job".to_owned()), ());
    let polled = provider.poll(&unknown, &workspace.workspace).await;
    let cancelled = provider.cancel(&unknown).await;

    assert!(matches!(
        submitted,
        Err(ProviderError::UnknownEndpoint { .. })
    ));
    assert!(matches!(polled, Err(ProviderError::UnknownJob { .. })));
    assert!(matches!(cancelled, Err(ProviderError::UnknownJob { .. })));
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
            async fn says_its_phases_and_saves_last() {
                super::says_its_phases_and_saves_last($subject).await;
            }

            #[tokio::test]
            async fn outputs_media_written_through_the_media_writer() {
                super::outputs_media_written_through_the_media_writer($subject).await;
            }

            #[tokio::test]
            async fn fails_with_the_right_kind_and_no_output() {
                super::fails_with_the_right_kind_and_no_output($subject).await;
            }

            #[tokio::test]
            async fn works_from_its_inputs_and_leaves_them_alone() {
                super::works_from_its_inputs_and_leaves_them_alone($subject).await;
            }

            #[tokio::test]
            async fn an_input_it_cannot_read_is_an_invalid_request() {
                super::an_input_it_cannot_read_is_an_invalid_request($subject).await;
            }

            #[tokio::test]
            async fn another_instance_carries_on_from_a_stored_handle_or_it_says_it_cannot() {
                super::another_instance_carries_on_from_a_stored_handle_or_it_says_it_cannot(
                    $subject,
                )
                .await;
            }

            #[tokio::test]
            async fn a_cancel_says_whether_it_was_honoured() {
                super::a_cancel_says_whether_it_was_honoured($subject).await;
            }

            #[tokio::test]
            async fn cancelling_a_finished_job_is_not_honoured_and_changes_nothing() {
                super::cancelling_a_finished_job_is_not_honoured_and_changes_nothing($subject)
                    .await;
            }

            #[tokio::test]
            async fn a_cancelled_workspace_stops_the_submission() {
                super::a_cancelled_workspace_stops_the_submission($subject).await;
            }

            #[tokio::test]
            async fn the_same_request_gives_the_same_frames_and_any_change_others() {
                super::the_same_request_gives_the_same_frames_and_any_change_others($subject).await;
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

/// The test Provider, forgetful or not.
fn test_provider(forgetful: bool) -> Subject {
    use studio_ml::TestProviderConfig;
    use studio_ml::test_provider::{FAIL_MARKER, TestProvider, fail_marker, refuse_marker};

    let instance = || {
        Arc::new(TestProvider::new(TestProviderConfig {
            latency: std::time::Duration::from_millis(20),
            progress_steps: 3,
            forgetful,
        }))
    };
    let provider = instance();
    let endpoint = provider.endpoints().remove(0);
    let fails = |marker: &str| text_to_video(&format!("A lighthouse {marker}"), 7);
    let typed = FailureKind::ALL.into_iter().flat_map(|kind| {
        [fail_marker(kind), refuse_marker(kind)].map(|marker| (fails(&marker), Some(kind)))
    });
    Subject {
        provider,
        fresh: instance(),
        endpoint,
        request: text_to_video("A lighthouse at dusk", 7),
        others: vec![
            text_to_video("A lighthouse at dusk", 8),
            text_to_video("A lighthouse at dawn", 7),
        ],
        inputs: ["quadrants.png", "counter-vp9.webm"].map(fixture),
        failing: typed.chain([(fails(FAIL_MARKER), None)]).collect(),
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

contract_suite!(the_test_provider, test_provider(false));
contract_suite!(the_forgetful_test_provider, test_provider(true));
