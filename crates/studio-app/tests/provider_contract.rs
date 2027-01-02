//! The `Provider` contract suite (ADR-0004, ADR-0019): what every Provider
//! adapter must do, checked through the core trait alone, with the real
//! `studio-media` reader and writer injected through the Job's workspace. Each check is
//! a function over a [`Subject`]; `contract_suite!` runs them all against one.
//! A cloud adapter runs it on recorded exchanges with its Provider.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::elevenlabs::{self, elevenlabs, sound, sound_of};
use common::fal::{self, animation, fal, still, video};
use common::jobs::{
    Workspace, decode, failure, finish, made, media, outputs, run, submit_and_finish,
};
use common::local::{Local, depth_fixture, ml_fixture, rembrandts_landmarks};
use common::secrecy::KEY;
use common::sounds::{RATE, write, write_video};
use serde_json::{Value as Json, json};
use studio_core::{
    AccountHash, BlobHash, CameraForm, CameraMove, CameraPath, CancelOutcome, CloneState,
    ControlKind, ControlMap, EditRate, EndpointDescriptor, EndpointId, FaceLandmarks, FailureKind,
    Format, JobHandle, JobId, JobOutput, JobPhase, JobRequest, JobStatus, KeyReader, MediaReader,
    MediaRef, MediaSpec, Millionths, MoveDirection, PixelFormat, Provider, ProviderError,
    ProviderId, ProviderKey, ProviderVoice, Rational, Resolution, SecretError, SideImage, SideView,
    SoundLayout, ThreeDKind, ThreeDReader, Value, VoiceSource, Word, WordTimings,
};
use studio_media::{Decoding, Reader};
use studio_ml::loopback::{Fault, Loopback, Recording};
use studio_ml::test_provider::{
    ALIGNMENT_ENDPOINT, CAMERA_MOVES_ENDPOINT, CAMERA_PATH_ENDPOINT, CHARACTER_VIEWS_ENDPOINT,
    CHARACTERS_ENDPOINT, CONTROL_MAPS_ENDPOINT, CameraStamp, DRIVING_AUDIO_ENDPOINT, FAIL_MARKER,
    InputStamp, LAYOUT_ENDPOINT, LIP_SYNC_ENDPOINT, MESH_OF_VIEWS_ENDPOINT, SPEECH_ENDPOINT,
    SPLAT_ENDPOINT, ShapeStamp, VOICE_CLONE_ENDPOINT, VOICES_ENDPOINT, fail_marker, marked,
    read_camera_stamp, read_input_stamp, refuse_marker,
};
use studio_ml::weights::fixtures;

/// A Provider under test, with requests it must fulfil and ones it must fail.
pub struct Subject {
    pub provider: Arc<dyn Provider>,
    /// Another instance of the same Provider, with no memory of what
    /// `provider` did, as after a restart.
    pub fresh: Arc<dyn Provider>,
    pub endpoint: EndpointDescriptor,
    /// A request the Endpoint fulfils.
    pub request: JobRequest,
    /// One whose Job, cancelled as soon as it is submitted, hasn't begun.
    pub cancelled: JobRequest,
    /// Requests that each differ from `request` in one field.
    pub others: Vec<JobRequest>,
    /// The files of the media those requests name, if they name any.
    pub files: Vec<PathBuf>,
    /// Requests that fail, at submission or as a Job, each with the kind of
    /// failure it must be: every kind this Provider can meet.
    pub failing: Vec<(JobRequest, Option<FailureKind>)>,
    /// What the Provider needs on disk for as long as it runs, if anything.
    pub kept: Option<tempfile::TempDir>,
    /// What stands in for the hosts of a Provider that runs its Jobs
    /// elsewhere, and so fetches its outputs instead of encoding them.
    pub hosts: Option<Loopback>,
}

impl Subject {
    /// A workspace holding the media `request` names, as a Job's does.
    fn workspace(&self, request: &JobRequest) -> Workspace {
        let named = request.inputs();
        let files = self
            .files
            .iter()
            .filter(|file| named.contains(&&media(file)));
        Workspace::with_inputs(&files.map(PathBuf::as_path).collect::<Vec<_>>())
    }
}

async fn reaches_a_terminal_status_that_stays(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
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
    let workspace = subject.workspace(&subject.request);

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

async fn outputs_what_was_asked_for(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
    let statuses = run(
        subject.provider.as_ref(),
        &subject.endpoint,
        &subject.request,
        &workspace,
    )
    .await;

    let made = made(&statuses);
    assert!(!made.is_empty());
    if let JobRequest::TextToSpeech { .. } = &subject.request {
        let timed = matches!(made.last(), Some(JobOutput::Words(_)));
        assert_eq!(timed, subject.endpoint.limits.speech.words);
    }
    let length = |spec: &MediaSpec| spec.sound().map(|sound| sound.duration);
    let mut heard = match &subject.request {
        JobRequest::Alignment { audio, .. } => length(&audio.spec),
        _ => None,
    };
    for output in made {
        let output = match output {
            JobOutput::File(file) => file.clone(),
            JobOutput::Words(words) => {
                words_are_as_asked(words, &subject.request, heard.expect("they are of a sound"));
                continue;
            }
            JobOutput::Value(value) => {
                value_is_as_asked(value, &subject.request);
                assert!(workspace.is_empty(), "a value is in no file");
                continue;
            }
            JobOutput::Clone(clone) => {
                assert!(subject.request.makes_clone(), "{:?}", subject.request);
                assert!(!clone.voice_id.is_empty());
                assert!(workspace.is_empty(), "a clone is in no file");
                continue;
            }
        };
        assert!(output.starts_with(workspace.dir()), "{}", output.display());
        let is_three_d = subject.request.three_d().is_some();
        assert!(
            // The writer writes pictures and sound.
            is_three_d || subject.hosts.is_some() || workspace.writer.created().contains(&output),
            "{} was not written through the MediaWriter",
            output.display()
        );
        let spec = match is_three_d {
            true => studio_3d::Reader.inspect(&output).unwrap().unwrap(),
            false => Reader::new(Decoding::Software).probe(&output).unwrap(),
        };
        heard = length(&spec).or(heard);
        match subject.hosts {
            Some(_) => is_of_the_shape_asked(&spec, &subject.request),
            None => is_as_asked(&spec, &subject.request),
        }
    }
}

/// Whether `made` is the kind of media `request` asks for, in its shape and
/// at least as long. A vendor's Model has sizes and a rate of its own, and
/// what follows from that isn't its adapter's to change.
fn is_of_the_shape_asked(made: &MediaSpec, request: &JobRequest) {
    let (frame_size, duration) = match request {
        JobRequest::TextToImage { frame_size, .. } => (frame_size, None),
        JobRequest::TextToVideo {
            duration,
            frame_size,
            ..
        }
        | JobRequest::ImageToVideo {
            duration,
            frame_size,
            ..
        } => (frame_size, Some(duration)),
        JobRequest::TextToSoundEffect { .. }
        | JobRequest::TextToMusic { .. }
        | JobRequest::VideoToAudio { .. } => {
            // Compressed sound comes in blocks of some hundredths of a second.
            let made = length_of_sound(made).checked_add(Rational::new(1, 10).unwrap());
            let (made, asked) = (made.unwrap(), length_asked(request));
            assert!(asked.is_none_or(|asked| made >= asked));
            if let JobRequest::VideoToAudio { .. } = request {
                // As long as the video, and not only long enough.
                let slack = Rational::new(1, 5).unwrap();
                let most = asked.unwrap().checked_add(slack).unwrap();
                assert!(made <= most, "{made} is longer than the video");
            }
            return;
        }
        JobRequest::TextToSpeech { .. } => return is_speech(made),
        JobRequest::DepthEstimation { media } => return is_the_map_of(&media.spec, made),
        JobRequest::LipSync { video, .. } => {
            let (MediaSpec::Video(given), MediaSpec::Video(made_video)) = (&video.spec, made)
            else {
                panic!("{request:?} made {made:?}");
            };
            lasts_about(made, given.duration, Rational::new(1, 5).unwrap());
            assert_eq!(
                (made_video.width, made_video.height, made_video.frame_rate),
                (given.width, given.height, given.frame_rate)
            );
            return;
        }
        JobRequest::TalkingVideo { image, audio, .. } => {
            let (given, sound) = (image.spec.size().unwrap(), audio.spec.sound().unwrap());
            assert_same_shape(made.size().unwrap(), given);
            return lasts_about(made, sound.duration, Rational::new(1, 5).unwrap());
        }
        JobRequest::ImageTo3D { kind, .. } => return assert_eq!(made.kind(), kind.media()),
        JobRequest::FaceDetection { .. }
        | JobRequest::FaceEmbedding { .. }
        | JobRequest::PoseEstimation { .. } => panic!("no vendor does this yet: {request:?}"),
        JobRequest::Alignment { .. } | JobRequest::VoiceClone { .. } => {
            panic!("{request:?} makes no media")
        }
    };
    let made_size = made.size().expect("a picture");
    assert_same_shape(made_size, (frame_size.width(), frame_size.height()));
    match (made, duration) {
        (MediaSpec::Image(_), None) => {}
        (MediaSpec::Video(video), Some(duration)) => {
            assert!(video.duration >= *duration, "{video:?}");
        }
        _ => panic!("{request:?} made {made:?}"),
    }
}

fn assert_same_shape(made: (u32, u32), asked: (u32, u32)) {
    let shape = |(width, height)| f64::from(width) / f64::from(height);
    assert!(
        (shape(made) / shape(asked) - 1.0).abs() < 0.02,
        "{}x{} != {}x{}",
        made.0,
        made.1,
        asked.0,
        asked.1
    );
}

/// Whether `made` is a video of `length` seconds, give or take `slack`.
fn lasts_about(made: &MediaSpec, length: Rational, slack: Rational) {
    let MediaSpec::Video(made) = made else {
        panic!("expected a video, got {made:?}");
    };
    let most = length.checked_add(slack).unwrap();
    let least = made.duration.checked_add(slack).unwrap();
    assert!(made.duration <= most && least >= length, "{made:?}");
}

/// Whether `made` is the kind of media `request` asks for, at its size, rate
/// and length.
fn is_as_asked(made: &MediaSpec, request: &JobRequest) {
    let (frame_size, time) = match request {
        JobRequest::TextToImage { frame_size, .. } => (*frame_size, None),
        // As large and as long, and at the same rate.
        JobRequest::DepthEstimation { media: given } | JobRequest::LipSync { video: given, .. } => {
            return is_the_map_of(&given.spec, made);
        }
        JobRequest::TalkingVideo { image, audio, .. } => {
            assert_eq!(made.size(), image.spec.size());
            let sound = audio.spec.sound().unwrap();
            // To the end of its last frame.
            return lasts_about(made, sound.duration, Rational::new(1, 24).unwrap());
        }
        JobRequest::TextToVideo {
            duration,
            frame_size,
            rate,
            ..
        }
        | JobRequest::ImageToVideo {
            duration,
            frame_size,
            rate,
            ..
        } => (*frame_size, Some((duration, rate))),
        JobRequest::FaceDetection { .. }
        | JobRequest::FaceEmbedding { .. }
        | JobRequest::PoseEstimation { .. }
        | JobRequest::Alignment { .. }
        | JobRequest::VoiceClone { .. } => {
            panic!("{request:?} makes no media")
        }
        JobRequest::TextToSoundEffect { .. }
        | JobRequest::TextToMusic { .. }
        | JobRequest::VideoToAudio { .. } => {
            let made = length_of_sound(made);
            assert!(length_asked(request).is_none_or(|asked| made == asked));
            return;
        }
        JobRequest::TextToSpeech { .. } => return is_speech(made),
        JobRequest::ImageTo3D {
            front,
            sides,
            kind,
            pbr_materials,
            seed,
        } => {
            assert_eq!(made.kind(), kind.media());
            let sides = sides.iter().map(|side| (side.view, side.image.blob));
            let sides = Vec::from_iter(sides);
            let stamp = ShapeStamp::of(&front.blob, &sides, *pbr_materials, *seed);
            assert_eq!(ShapeStamp::read(made), Some(stamp));
            return;
        }
    };
    assert_eq!(made.size(), Some((frame_size.width(), frame_size.height())));
    match (made, time) {
        (MediaSpec::Image(_), None) => {}
        (MediaSpec::Video(video), Some((duration, rate))) => {
            assert_eq!(
                video.frame_rate,
                Rational::new(i64::from(rate.num()), rate.den()).unwrap()
            );
            assert!(video.duration >= *duration, "{video:?}");
        }
        _ => panic!("{request:?} made {made:?}"),
    }
}

/// How long `made` is, which is to be a sound and nothing else.
fn length_of_sound(made: &MediaSpec) -> Rational {
    match made {
        MediaSpec::Audio(sound) => sound.duration,
        other => panic!("the sound is {other:?}"),
    }
}

/// How long the sound that `request` asks for is to be, if it says.
fn length_asked(request: &JobRequest) -> Option<Rational> {
    match request {
        JobRequest::TextToSoundEffect { duration, .. }
        | JobRequest::TextToMusic { duration, .. } => *duration,
        JobRequest::VideoToAudio { video, .. } => match &video.spec {
            MediaSpec::Video(video) => Some(video.duration),
            other => panic!("the video is {other:?}"),
        },
        other => panic!("{other:?} asks for no length of sound"),
    }
}

/// Whether `made` is a sound of some length: how long a text takes to say is up
/// to the Model.
fn is_speech(made: &MediaSpec) {
    assert!(length_of_sound(made) > Rational::ZERO, "{made:?}");
}

/// Whether `made` is as large as `source`, and a video with as many Frames
/// over the same time if that is one.
fn is_the_map_of(source: &MediaSpec, made: &MediaSpec) {
    assert_eq!(made.size(), source.size());
    match (source, made) {
        (MediaSpec::Image(_), MediaSpec::Image(_)) => {}
        (MediaSpec::Video(source), MediaSpec::Video(made)) => {
            assert_eq!(made.frames, source.frames);
            assert_eq!(made.frame_rate, source.frame_rate);
            assert_eq!(made.duration, source.duration);
        }
        _ => panic!("the map of {source:?} is {made:?}"),
    }
}

/// Whether `words` are those of the text in `request`, in order, and at times
/// that can be right in a sound of `length` seconds.
fn words_are_as_asked(words: &[Word], request: &JobRequest, length: Rational) {
    let (JobRequest::TextToSpeech { text, .. } | JobRequest::Alignment { text, .. }) = request
    else {
        panic!("{request:?} says nothing, yet it has words: {words:?}");
    };
    let told = words.iter().map(|word| word.text.as_str());
    assert_eq!(
        Vec::from_iter(told),
        Vec::from_iter(text.split_whitespace())
    );
    WordTimings::within(words.to_vec(), length).expect("they fit the sound");
}

/// Whether `value` is what `request` asks an analysis for.
fn value_is_as_asked(value: &Value, request: &JobRequest) {
    match (value, request) {
        (Value::Faces(faces), JobRequest::FaceDetection { media }) => {
            let times: Vec<_> = faces.frames().iter().map(|frame| frame.pts).collect();
            is_one_for_each_frame(&times, media);
        }
        (Value::FaceEmbedding(_), JobRequest::FaceEmbedding { .. }) => {}
        (Value::PoseTrack(track), JobRequest::PoseEstimation { media }) => {
            let times: Vec<_> = track.frames().iter().map(|frame| frame.pts).collect();
            is_one_for_each_frame(&times, media);
        }
        _ => panic!("{request:?} found {value:?}"),
    }
}

/// Whether `times` are those of the Frames of `media`, in order.
fn is_one_for_each_frame(times: &[Rational], media: &MediaRef) {
    let frames = match &media.spec {
        MediaSpec::Video(video) => video.frames,
        _ => 1,
    };
    assert_eq!(times.len() as u64, frames);
    assert_eq!(times[0], Rational::ZERO);
    assert!(times.is_sorted_by(|a, b| a < b), "{times:?}");
}

async fn says_its_phases_and_saves_last(subject: Subject) {
    let workspace = subject.workspace(&subject.request);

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
        let workspace = subject.workspace(request);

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

async fn leaves_its_inputs_alone(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
    let inputs = &workspace.workspace.inputs;
    assert_eq!(inputs.len(), subject.request.inputs().len());
    assert!(!inputs.is_empty(), "the request names no media");

    run(
        subject.provider.as_ref(),
        &subject.endpoint,
        &subject.request,
        &workspace,
    )
    .await;

    for input in inputs {
        assert_eq!(media(&input.file), input.media, "the input changed");
    }
}

async fn an_input_it_cannot_read_is_an_invalid_request(subject: Subject) {
    let mut workspace = subject.workspace(&subject.request);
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
    for request in [&subject.request, &subject.cancelled] {
        let submitted = subject.workspace(request);
        let job = provider
            .submit(&subject.endpoint, request, &submitted.workspace)
            .await
            .expect("submit");
        let stored = serde_json::to_string(&job).unwrap();
        handles.push(serde_json::from_str::<JobHandle>(&stored).unwrap());
    }
    let workspace = subject.workspace(&subject.request);
    assert_eq!(provider.can_resume(), fresh.can_resume());

    if fresh.can_resume() {
        let resumed = finish(fresh, &handles[0], &workspace).await;
        assert!(!made(&resumed).is_empty());
        let files = outputs(&resumed);
        assert!(files.iter().all(|file| file.starts_with(workspace.dir())));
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
    let workspace = subject.workspace(&subject.cancelled);
    let job = provider
        .submit(&subject.endpoint, &subject.cancelled, &workspace.workspace)
        .await
        .expect("submit");

    let cancelled = provider.cancel(&job).await.unwrap();

    ends_as_the_cancel_said(provider, &job, cancelled).await;
}

async fn cancelling_a_finished_job_is_not_honoured_and_changes_nothing(subject: Subject) {
    let provider = subject.provider.as_ref();
    let workspace = subject.workspace(&subject.request);
    let (job, statuses) =
        submit_and_finish(provider, &subject.endpoint, &subject.request, &workspace).await;

    let cancelled = provider.cancel(&job).await.unwrap();

    assert_eq!(cancelled, CancelOutcome::NotHonoured);
    let polled = provider.poll(&job, &workspace.workspace).await.unwrap();
    assert_eq!(Some(&polled), statuses.last());
    assert!(outputs(&statuses).iter().all(|file| file.is_file()));
}

async fn a_cancelled_workspace_stops_the_submission(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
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

/// The content of each frame of `file`, or of the whole of it if it holds only
/// sound or is 3D media. A cloud Provider's video is too large to keep several of
/// decoded.
fn frames(file: &Path) -> Vec<BlobHash> {
    if let Ok(Some(_)) = studio_3d::Reader.inspect(file) {
        return vec![BlobHash::of(&std::fs::read(file).unwrap())];
    }
    if let MediaSpec::Audio(_) = media(file).spec {
        return vec![media(file).blob];
    }
    let (_, frames) = decode(file, PixelFormat::Rgb8);
    frames
        .iter()
        .map(|frame| BlobHash::of(&frame.data))
        .collect()
}

/// But for a clone, which is another voice each time.
async fn the_same_request_gives_the_same_result_and_any_change_another(subject: Subject) {
    let mut decoded = Vec::new();
    let requests = [&subject.request, &subject.request]
        .into_iter()
        .chain(&subject.others);
    for request in requests {
        let workspace = subject.workspace(request);
        let statuses = run(
            subject.provider.as_ref(),
            &subject.endpoint,
            request,
            &workspace,
        )
        .await;
        let results = made(&statuses).iter().map(|output| match output {
            JobOutput::File(file) => (frames(file), None),
            other => (Vec::new(), Some(other.clone())),
        });
        decoded.push(results.collect::<Vec<_>>());
    }

    assert_eq!(
        decoded[0] == decoded[1],
        !subject.request.makes_clone(),
        "what the same request gave twice"
    );
    for (other, frames) in subject.others.iter().zip(&decoded[2..]) {
        assert!(&decoded[0] != frames, "{other:?} gave the same");
    }
}

/// Whether `subject`'s Provider looks after the clone that its Job made.
async fn a_clone_is_in_the_account_of_the_key_and_is_removed_from_no_other(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
    let (provider, endpoint) = (subject.provider.as_ref(), &subject.endpoint);
    let statuses = run(provider, endpoint, &subject.request, &workspace).await;
    let [JobOutput::Clone(clone)] = made(&statuses) else {
        panic!("expected one clone, got {statuses:?}");
    };
    let own_voices = endpoint.limits.speech.own_voices.as_ref();
    let voice = ProviderVoice {
        provider: endpoint.provider.clone(),
        set: own_voices.expect("it clones into a set").name.clone(),
        voice_id: clone.voice_id.clone(),
    };

    let cloner = provider.cloner().expect("it clones voices");
    let account = cloner.account().await.expect("the key may read it");
    assert_eq!(clone.account, account);
    let again = subject.fresh.cloner().unwrap().account().await;
    assert_eq!(again, Ok(account), "one key is for one account");
    if clone.verified {
        let state = cloner.state(&voice, account).await;
        assert_eq!(state, Ok(CloneState::Ready));
    }
    let elsewhere = AccountHash::of(&endpoint.provider, "somebody else's");
    assert!(cloner.state(&voice, elsewhere).await.is_err());
    assert!(cloner.remove(&voice, elsewhere).await.is_err());
    assert_eq!(cloner.remove(&voice, account).await, Ok(()));
    let again = cloner.remove(&voice, account).await;
    assert_eq!(again, Ok(()), "it is gone already");
    let state = cloner.state(&voice, account).await;
    assert_eq!(state, Ok(CloneState::Gone));
}

async fn refuses_foreign_endpoints_and_unknown_jobs(subject: Subject) {
    let workspace = subject.workspace(&subject.request);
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

/// The Endpoint is sent a camera in the form it declares, and in no other. A
/// vendor's host says what it was sent, and the test Provider's Frames do.
async fn takes_a_camera_in_the_form_it_declares(subject: Subject) {
    let request = directed(subject.request.clone(), 2.0);
    let workspace = subject.workspace(&request);
    let (provider, endpoint) = (subject.provider.as_ref(), &subject.endpoint);
    let (JobRequest::TextToVideo {
        camera, duration, ..
    }
    | JobRequest::ImageToVideo {
        camera, duration, ..
    }) = &request
    else {
        unreachable!("only a video is directed");
    };
    let path = camera.as_ref().unwrap();
    let told = endpoint.limits.camera.told(path, *duration);
    let said = |request: &JobRequest| match request {
        JobRequest::TextToVideo { prompt, .. } | JobRequest::ImageToVideo { prompt, .. } => {
            let moves: Vec<String> = told.iter().map(ToString::to_string).collect();
            format!("{prompt}\n\n{}", moves.join(" "))
        }
        _ => unreachable!("only a video is directed"),
    };
    if let Some(hosts) = &subject.hosts {
        assert_eq!(endpoint.limits.camera, CameraForm::Words, "{}", endpoint.id);
        // Nobody recorded an answer to it, so it is turned away.
        hosts.script(&endpoint.id.0, [Fault::status(422, [])]);
        let _ = provider
            .submit(endpoint, &request, &workspace.workspace)
            .await;
        let bodies = hosts.requests().into_iter();
        let bodies =
            bodies.filter_map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).ok());
        let prompts: Vec<_> = bodies.map(|body| body["prompt"].clone()).collect();
        assert!(prompts.contains(&said(&request).into()), "{prompts:?}");
        return;
    }
    let files = outputs(&run(provider, endpoint, &request, &workspace).await);
    let (_, shown) = decode(&files[0], PixelFormat::Nv12);
    let stamps: Vec<_> = shown.iter().map(read_camera_stamp).collect();
    let expected: Vec<_> = match &endpoint.limits.camera {
        // The container may round a Frame's time.
        CameraForm::Path { .. } => (0..shown.len() as i64)
            .map(|index| Rational::new(index, 24).unwrap())
            .map(|time| Some(CameraStamp::of(&path.at(time))))
            .collect(),
        CameraForm::Moves { .. } => {
            let stamp = CameraStamp::told(told[0].direction);
            vec![Some(stamp); shown.len()]
        }
        CameraForm::Words => {
            let mut worded = subject.request.clone();
            let words = said(&request);
            if let JobRequest::TextToVideo { prompt, .. }
            | JobRequest::ImageToVideo { prompt, .. } = &mut worded
            {
                *prompt = words;
            }
            let workspace = subject.workspace(&worded);
            let same = outputs(&run(provider, endpoint, &worded, &workspace).await);
            assert!(frames(&files[0]) == frames(&same[0]), "it had other words");
            vec![None; shown.len()]
        }
    };
    assert_eq!(stamps, expected);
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
            async fn outputs_what_was_asked_for() {
                super::outputs_what_was_asked_for($subject).await;
            }

            #[tokio::test]
            async fn fails_with_the_right_kind_and_no_output() {
                super::fails_with_the_right_kind_and_no_output($subject).await;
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
            async fn the_same_request_gives_the_same_result_and_any_change_another() {
                super::the_same_request_gives_the_same_result_and_any_change_another($subject)
                    .await;
            }

            #[tokio::test]
            async fn refuses_foreign_endpoints_and_unknown_jobs() {
                super::refuses_foreign_endpoints_and_unknown_jobs($subject).await;
            }
        }
    };
}

/// The checks of an Endpoint whose requests name media, beside the rest.
macro_rules! input_suite {
    ($name:ident, $subject:expr) => {
        mod $name {
            use super::*;

            #[tokio::test]
            async fn leaves_its_inputs_alone() {
                super::leaves_its_inputs_alone($subject).await;
            }

            #[tokio::test]
            async fn an_input_it_cannot_read_is_an_invalid_request() {
                super::an_input_it_cannot_read_is_an_invalid_request($subject).await;
            }
        }
    };
}

/// The check of an Endpoint that makes video, beside the rest.
macro_rules! camera_suite {
    ($name:ident, $subject:expr) => {
        #[tokio::test]
        async fn $name() {
            takes_a_camera_in_the_form_it_declares($subject).await;
        }
    };
}

/// Shows the Endpoint two images of one Character and, if it takes two, one of
/// another, and checks that they arrive in that order under their names.
async fn takes_the_characters_it_declares(subject: Subject) {
    let request = &subject.request;
    let takes = subject.endpoint.limits.characters;
    let shown = request.characters();
    assert_eq!(shown.len(), takes.most.min(2) as usize);
    let workspace = subject.workspace(request);
    let (provider, endpoint) = (subject.provider.as_ref(), &subject.endpoint);

    let files = outputs(&run(provider, endpoint, request, &workspace).await);

    let blobs: Vec<Vec<BlobHash>> = shown
        .iter()
        .map(|character| character.images.iter().map(|image| image.blob).collect())
        .collect();
    let names = shown.iter().map(|character| character.name.as_str());
    let shown: Vec<_> = names.zip(blobs.iter().map(Vec::as_slice)).collect();
    let first_image = match request {
        JobRequest::ImageToVideo { first_image, .. } => Some(&first_image.blob),
        _ => None,
    };
    let stamp = InputStamp::shown(first_image, &shown);
    let (_, frames) = decode(&files[0], PixelFormat::Rgb8);
    for frame in &frames {
        assert_eq!(read_input_stamp(frame), Some(stamp));
    }
}

/// The check of an Endpoint that takes Characters, beside the rest.
macro_rules! character_suite {
    ($name:ident, $subject:expr) => {
        #[tokio::test]
        async fn $name() {
            takes_the_characters_it_declares($subject).await;
        }
    };
}

/// Steers the Endpoint by as many Control Maps as it takes, and checks that
/// each arrives as what it is and as strong as asked.
async fn takes_the_control_maps_it_declares(subject: Subject) {
    let (request, endpoint) = (&subject.request, &subject.endpoint);
    let takes = &endpoint.limits.controls;
    let maps = request.controls();
    assert_eq!(maps.len(), takes.most as usize);
    assert!(
        maps.iter()
            .all(|map| map.strength.is_some() == takes.strength.is_some())
    );
    let workspace = subject.workspace(request);

    let files = outputs(&run(&*subject.provider, endpoint, request, &workspace).await);

    let maps: Vec<_> = maps
        .iter()
        .map(|map| (map.kind, map.strength, map.media.blob))
        .collect();
    let first_image = match request {
        JobRequest::ImageToVideo { first_image, .. } => Some(&first_image.blob),
        _ => None,
    };
    let stamp = InputStamp::given(first_image, &[], &maps);
    let (_, frames) = decode(&files[0], PixelFormat::Rgb8);
    for frame in &frames {
        assert_eq!(read_input_stamp(frame), Some(stamp));
    }
}

/// The check of an Endpoint that takes Control Maps, beside the rest.
macro_rules! control_suite {
    ($name:ident, $subject:expr) => {
        #[tokio::test]
        async fn $name() {
            takes_the_control_maps_it_declares($subject).await;
        }
    };
}

fn text_to_video(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: prompt.to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed,
    }
}

fn text_to_image(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToImage {
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: prompt.to_owned(),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        seed,
    }
}

fn image_to_video(first_image: &str, prompt: &str, seed: u64) -> JobRequest {
    JobRequest::ImageToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        first_image: media(&fixture(first_image)),
        prompt: prompt.to_owned(),
        duration: Rational::new(1, 2).unwrap(),
        frame_size: Format::new(128, 96).unwrap(),
        resolution: None,
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed,
    }
}

/// The test Provider, forgetful or not, by its Endpoint for what `request`
/// asks for of a prompt and a seed.
fn test_provider(forgetful: bool, request: fn(&str, u64) -> JobRequest) -> Subject {
    use studio_ml::TestProviderConfig;
    use studio_ml::test_provider::TestProvider;

    let instance = || {
        let config = TestProviderConfig {
            latency: std::time::Duration::from_millis(20),
            progress_steps: 3,
            forgetful,
            metered: false,
            other_model: false,
            steered: true,
            faces: true,
            sounds: true,
            cloud: false,
            accounts: true,
            three_d: true,
        };
        Arc::new(TestProvider::with_keys(config, Arc::new(TestKey)))
    };
    let provider = instance();
    let asked = request("A lighthouse at dusk", 7);
    let mut endpoints = provider.endpoints().into_iter();
    let endpoint = endpoints.find(|e| e.offers(asked.capability())).unwrap();
    let fails = |marker: &str| request(&format!("A lighthouse {marker}"), 7);
    let typed = FailureKind::ALL.into_iter().flat_map(|kind| {
        [fail_marker(kind), refuse_marker(kind)].map(|marker| (fails(&marker), Some(kind)))
    });
    Subject {
        provider,
        fresh: instance(),
        endpoint,
        request: asked.clone(),
        cancelled: asked,
        others: vec![
            request("A lighthouse at dusk", 8),
            request("A lighthouse at dawn", 7),
        ],
        files: Vec::new(),
        failing: typed.chain([(fails(FAIL_MARKER), None)]).collect(),
        kept: None,
        hosts: None,
    }
}

/// fal by its Endpoint for stills, on exchanges with its queue.
fn fal_stills() -> Subject {
    let hosts = Loopback::replay(fal::recordings(STILLS));
    fal_by(fal::ENDPOINT, hosts, still)
}

const STILLS: [&str; 4] = [
    "fal/still_made",
    "fal/still_cancelled",
    "fal/still_others",
    "fal/still_failed",
];

/// fal by its Endpoint `id`, on `hosts`, which have what is recorded about
/// stills for it. `request` makes a request of a prompt and a seed.
fn fal_by(id: &str, hosts: Loopback, request: impl Fn(&str, u64) -> JobRequest) -> Subject {
    let provider = fal(hosts.port());
    let endpoint = common::local::endpoint(&*provider, id);
    Subject {
        fresh: fal(hosts.port()),
        provider,
        endpoint,
        request: request(fal::PROMPT, 0),
        cancelled: request("A lighthouse nobody waits for", 0),
        others: vec![request(fal::PROMPT, 1), request("A lighthouse at dawn", 0)],
        files: Vec::new(),
        failing: FAILING
            .map(|(why, kind)| (request(&format!("A lighthouse {why}"), 0), kind))
            .into(),
        hosts: Some(hosts),
        kept: None,
    }
}

/// How the prompts end that the recordings about stills have a failure for.
const FAILING: [(&str, Option<FailureKind>); 11] = [
    ("with a bad key", Some(FailureKind::BadKey)),
    ("with a limited key", Some(FailureKind::BadKey)),
    ("without credit", Some(FailureKind::NoCredit)),
    ("too many", Some(FailureKind::Overloaded)),
    ("that is gone", Some(FailureKind::Unavailable)),
    ("that is refused", Some(FailureKind::RefusedContent)),
    ("that is blacked out", Some(FailureKind::RefusedContent)),
    ("that is no prompt", Some(FailureKind::InvalidRequest)),
    ("without a runner", Some(FailureKind::Unavailable)),
    ("of last week", Some(FailureKind::Expired)),
    ("that never was", None),
];

/// fal by its Endpoint `id`, which makes a `kind` of the front and `views` of a
/// thing, and answers like the recording `made`. `input` is what it is told for a
/// seed and the links to them, the front first.
fn fal_in_3d(
    id: &str,
    (kind, made): (ThreeDKind, &str),
    views: &[SideView],
    input: impl Fn(u64, &[&str]) -> Json,
) -> Subject {
    // Each prompt of the recordings is another front here.
    let failing = FAILING.into_iter().map(|(why, _)| why);
    let fronts = Vec::from_iter(
        ["at dusk", "at dawn", "nobody waits for"]
            .into_iter()
            .chain(failing),
    );
    let dir = tempfile::tempdir().unwrap();
    // Seed3D takes none that is smaller.
    let count = (fronts.len() + views.len()) as u32;
    let pictures = Vec::from_iter((0..count).map(|at| {
        let (name, side) = (format!("seen{at}"), 300 + at);
        common::faces::still_of(dir.path(), &name, (side, side), &[])
    }));
    let config = |port| studio_ml::ProvidersConfig {
        loopback_port: Some(port),
        fal_links_file: Some(dir.path().join("links.json")),
        ..studio_ml::ProvidersConfig::default()
    };
    let (links, there) = fal::have_uploaded(&config, &pictures);
    let front = |prompt: &str| {
        let found = fronts.iter().position(|front| prompt.ends_with(front));
        found.unwrap_or_else(|| panic!("no front stands for {prompt:?}"))
    };
    let sides = &pictures[fronts.len()..];
    let side_links = &links[fronts.len()..];
    let mut recordings = fal::stills_in_3d(STILLS, id, made, |prompt, seed| {
        let links = Vec::from_iter([&links[front(prompt)]].into_iter().chain(side_links));
        input(seed, &Vec::from_iter(links.into_iter().map(String::as_str)))
    });
    recordings.push(there);
    let hosts = Loopback::replay(recordings);
    let config = config(hosts.port());
    let subject = fal_never_blacked_out(id, hosts, |prompt, seed| JobRequest::ImageTo3D {
        front: media(&pictures[front(prompt)]),
        sides: (views.iter().zip(sides))
            .map(|(view, side)| SideImage {
                view: *view,
                image: media(side),
            })
            .collect(),
        kind,
        pbr_materials: false,
        seed,
    });
    // One that takes no seed makes no other of the same pictures here.
    let takes_seed = subject.endpoint.takes_seed;
    let others = subject.others.into_iter().skip(usize::from(!takes_seed));
    Subject {
        provider: fal::fal_from(&config, Some(KEY)),
        fresh: fal::fal_from(&config, Some(KEY)),
        others: others.collect(),
        files: pictures,
        kept: Some(dir),
        ..subject
    }
}

fn fal_making_a_splat() -> Subject {
    let splat = (ThreeDKind::Splat, "fal/splat_made");
    fal_in_3d(fal::SPLAT_ENDPOINT, splat, &[], |seed, links| {
        json!({
            "enable_splat_glb": true,
            "num_gaussians": 262_144,
            "seed": seed,
            "image_url": links[0],
        })
    })
}

fn fal_making_a_mesh() -> Subject {
    let mesh = (ThreeDKind::Mesh, "fal/trellis_mesh_made");
    fal_in_3d(fal::MESH_ENDPOINT, mesh, &[], |seed, links| {
        json!({
            "resolution": 1024,
            "decimation_target": 500_000,
            "texture_size": 2048,
            "seed": seed,
            "image_url": links[0],
        })
    })
}

fn fal_making_a_mesh_in_metres() -> Subject {
    let mesh = (ThreeDKind::Mesh, "fal/tripo_mesh_made");
    fal_in_3d(fal::SIZED_MESH_ENDPOINT, mesh, &[], |seed, links| {
        json!({
            "texture": true,
            "pbr": true,
            "texture_quality": "standard",
            "geometry_quality": "standard",
            "face_limit": 500_000,
            "auto_size": true,
            "orientation": "default",
            "model_seed": seed,
            "texture_seed": seed,
            "image_url": links[0],
        })
    })
}

fn fal_making_a_mesh_of_listed_views() -> Subject {
    let (id, views) = (fal::LISTED_VIEWS_ENDPOINT, &SideView::ALL);
    let mesh = (ThreeDKind::Mesh, "fal/rodin_mesh_made");
    fal_in_3d(id, mesh, views, |seed, links| {
        json!({
            "tier": "Gen-2.5-High",
            "quality_mesh_option": "500K Triangle",
            "material": "PBR",
            "geometry_file_format": "glb",
            "seed": seed,
            "image_urls": links,
        })
    })
}

fn fal_making_a_mesh_of_named_views() -> Subject {
    let (id, views) = (fal::NAMED_VIEWS_ENDPOINT, &SideView::ALL);
    let mesh = (ThreeDKind::Mesh, "fal/seed3d_mesh_made");
    fal_in_3d(id, mesh, views, |_, links| {
        json!({
            "texture": true,
            "geometry_quality": "medium",
            "texture_resolution": "4k",
            "output_format": "glb",
            "image_url": links[0],
            "left_image_url": links[1],
            "back_image_url": links[2],
            "right_image_url": links[3],
        })
    })
}

/// fal by its Endpoint `id`, on `hosts`. `request` makes a request of a
/// prompt.
fn fal_videos(id: &str, hosts: Loopback, request: impl Fn(&str) -> JobRequest) -> Subject {
    let provider = fal(hosts.port());
    let mut endpoints = provider.endpoints().into_iter();
    let endpoint = endpoints.find(|e| e.id.0 == id).unwrap();
    let failing = [
        ("too many", Some(FailureKind::Overloaded)),
        ("that is refused", Some(FailureKind::RefusedContent)),
        ("that never was", None),
        ("of last week", Some(FailureKind::Expired)),
    ];
    Subject {
        fresh: fal(hosts.port()),
        provider,
        endpoint,
        request: request(fal::PROMPT),
        cancelled: request("A lighthouse nobody waits for"),
        others: vec![request("A lighthouse at dawn")],
        files: Vec::new(),
        failing: failing
            .map(|(why, kind)| (request(&format!("A lighthouse {why}")), kind))
            .into(),
        kept: None,
        hosts: Some(hosts),
    }
}

/// fal by its cheapest Text-to-video Endpoint.
fn fal_filming() -> Subject {
    let recordings = fal::recordings(["fal/video_made", "fal/videos_more"]);
    fal_videos(fal::VIDEO_ENDPOINT, Loopback::replay(recordings), video)
}

/// fal by its Image-to-video Endpoint.
fn fal_animating() -> Subject {
    let picture = fal::picture();
    let hosts = Loopback::replay(fal::animations());
    let mut subject = fal_videos(fal::ANIMATION_ENDPOINT, hosts, |prompt| {
        animation(&picture, prompt, 0)
    });
    subject.others.push(animation(&picture, fal::PROMPT, 1));
    subject.files = vec![picture];
    subject
}

/// Seedream's Endpoint for editing, which shows Ana by two pictures and Bo by
/// one.
fn fal_drawing_characters() -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let pictures = fal::pictures(dir.path(), 3);
    let (uploads, links) = fal::uploads(&fal::read_all(&pictures));
    let mut recordings = fal::recordings(STILLS).to_vec();
    fal::submit_to(&mut recordings, fal::CHARACTERS_ENDPOINT, |prompt, seed| {
        json!({
            "prompt": format!("Figure 1 and Figure 2 show Ana. Figure 3 shows Bo.\n{prompt}"),
            "image_size": { "width": 2048, "height": 2048 },
            "num_images": 1,
            "max_images": 1,
            "seed": seed,
            "image_urls": links,
        })
    });
    recordings.push(uploads);
    let shown: [(&str, &[PathBuf]); 2] = [("Ana", &pictures[..2]), ("Bo", &pictures[2..])];
    let hosts = Loopback::replay(recordings);
    let request = |prompt: &str, seed| {
        let mut request = fal::showing(still(prompt, seed), &shown);
        if let JobRequest::TextToImage { frame_size, .. } = &mut request {
            *frame_size = Format::new(2048, 2048).unwrap();
        }
        request
    };
    let subject = fal_by(fal::CHARACTERS_ENDPOINT, hosts, request);
    Subject {
        files: pictures,
        kept: Some(dir),
        ..subject
    }
}

/// fal by its Endpoint `id` for videos, which shows Ana by two pictures.
/// `input` is what fal should be sent for a prompt, a seed and the links to
/// the pictures: the first image, unless it is made `from_text`, and Ana's.
fn fal_filming_ana(
    id: &str,
    from_text: bool,
    input: fn(&str, u64, &[String]) -> serde_json::Value,
) -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let mut pictures = fal::pictures(dir.path(), 2);
    let ana = pictures.clone();
    if !from_text {
        pictures.insert(0, fal::picture());
    }
    let (uploads, links) = fal::uploads(&fal::read_all(&pictures));
    let mut recordings = fal::recordings(["fal/picture_animated", "fal/animations_more"]);
    // The picture that was recorded isn't uploaded here.
    recordings[0].exchanges.drain(..2);
    fal::submit_to(&mut recordings, id, |prompt, seed| {
        input(prompt, seed, &links)
    });
    recordings.push(uploads);
    let subject = fal_videos(id, Loopback::replay(recordings), |prompt| {
        let mut request = animation(&fal::picture(), prompt, 0);
        if from_text {
            request = from_text_alone(request);
        }
        fal::showing(request, &[("Ana", &ana)])
    });
    Subject {
        files: pictures,
        kept: Some(dir),
        ..subject
    }
}

/// `request` for a video, without its first image.
fn from_text_alone(request: JobRequest) -> JobRequest {
    let JobRequest::ImageToVideo {
        prompt,
        duration,
        frame_size,
        resolution,
        rate,
        camera,
        characters,
        controls,
        seed,
        ..
    } = request
    else {
        panic!("{request:?} has no first image");
    };
    JobRequest::TextToVideo {
        audio: None,
        prompt,
        duration,
        frame_size,
        resolution,
        rate,
        camera,
        characters,
        controls,
        seed,
    }
}

/// What Kling is sent to show Ana as an element.
fn as_an_element(prompt: &str, ana: &[String]) -> serde_json::Value {
    json!({
        "prompt": format!("@Element1 shows Ana.\n{prompt}"),
        "aspect_ratio": "16:9",
        "duration": 4,
        "resolution": "720p",
        "elements": [{
            "frontal_image_url": ana[0],
            "reference_image_urls": [ana[1]],
        }],
    })
}

/// Kling 4, from a first image.
fn fal_animating_a_character() -> Subject {
    fal_filming_ana(fal::ELEMENTS_ENDPOINT, false, |prompt, _, links| {
        let mut input = as_an_element(prompt, &links[1..]);
        input["start_image_url"] = links[0].as_str().into();
        input
    })
}

/// Kling 4 Flash, from text alone.
fn fal_filming_a_character() -> Subject {
    fal_filming_ana(fal::CHEAPER_ELEMENTS_ENDPOINT, true, |prompt, _, links| {
        as_an_element(prompt, links)
    })
}

/// Wan 3.0 from references.
fn fal_filming_a_character_by_references() -> Subject {
    fal_filming_ana(fal::REFERENCES_ENDPOINT, true, |prompt, seed, links| {
        json!({
            "prompt": format!("Image 1 and Image 2 show Ana.\n{prompt}"),
            "aspect_ratio": "16:9",
            "duration": 4,
            "resolution": "720p",
            "audio": false,
            "seed": seed,
            "reference_image_urls": links,
        })
    })
}

/// fal by its Endpoint that follows a camera, without one.
fn fal_animating_undirected() -> Subject {
    let picture = fal::picture();
    let (uploads, links) = fal::uploads(&[std::fs::read(&picture).unwrap()]);
    let mut recordings = fal::recordings(["fal/picture_animated", "fal/animations_more"]);
    recordings[0].exchanges.drain(..2);
    fal::submit_to(&mut recordings, fal::CAMERA_ENDPOINT, |prompt, seed| {
        json!({
            "prompt": prompt,
            "duration": 3.75,
            "resolution": "768P",
            "prompt_expansion_mode": "disabled",
            "seed": seed,
            "image_url": links[0],
        })
    });
    recordings.push(uploads);
    let animation = |prompt: &str, seed| {
        let mut request = animation(&picture, prompt, seed);
        if let JobRequest::ImageToVideo {
            duration,
            resolution,
            ..
        } = &mut request
        {
            *duration = Rational::new(15, 4).unwrap();
            *resolution = Resolution::new(768);
        }
        request
    };
    let hosts = Loopback::replay(recordings);
    let mut subject = fal_videos(fal::CAMERA_ENDPOINT, hosts, |prompt| animation(prompt, 0));
    subject.others.push(animation(fal::PROMPT, 1));
    subject.files = vec![picture];
    subject
}

/// Z-Image with a ControlNet, by a map of poses.
fn fal_drawing_by_a_map() -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let maps = fal::pictures(dir.path(), 1);
    let (uploads, links) = fal::uploads(&fal::read_all(&maps));
    let mut recordings = fal::recordings(STILLS).to_vec();
    fal::submit_to(&mut recordings, fal::CONTROLLED_ENDPOINT, |prompt, seed| {
        json!({
            "prompt": prompt,
            "image_size": { "width": fal::SIDE, "height": fal::SIDE },
            "seed": seed,
            "num_images": 1,
            "output_format": "png",
            "enable_prompt_expansion": false,
            "control_scale": 0.6,
            "preprocess": "none",
            "image_url": links[0],
        })
    });
    recordings.push(uploads);
    let hosts = Loopback::replay(recordings);
    let subject = fal_by(fal::CONTROLLED_ENDPOINT, hosts, |prompt, seed| {
        fal::steered(still(prompt, seed), ControlKind::Pose, &maps[0], 0.6)
    });
    Subject {
        files: maps,
        kept: Some(dir),
        ..subject
    }
}

/// LTX, by the map of a video and a first image, or `from_text` without one.
fn fal_restyling(from_text: bool) -> Subject {
    let (first, map) = (fal::picture(), fal::footage());
    let (uploads, links) = fal::uploads(&[std::fs::read(&first).unwrap()]);
    let (upload, map_at) = fal::upload_of_a_video();
    let mut recordings = fal::recordings(["fal/picture_animated", "fal/animations_more"]);
    recordings[0].exchanges.drain(..2);
    fal::submit_to(&mut recordings, fal::RESTYLE_ENDPOINT, |prompt, seed| {
        let mut input = json!({
            "prompt": prompt,
            "video_size": { "width": 1280, "height": 720 },
            "match_video_length": false,
            "num_frames": 89,
            "match_input_fps": false,
            "fps": 24.0,
            "generate_audio": false,
            "camera_lora": "none",
            "enable_prompt_expansion": false,
            "video_strength": 0.8,
            "preprocessor": "none",
            "ic_lora_type": "union",
            "seed": seed,
            "video_url": map_at,
        });
        if !from_text {
            input["image_url"] = links[0].as_str().into();
        }
        input
    });
    recordings.extend([uploads, upload]);
    let request = |prompt: &str, seed| {
        let mut request = animation(&first, prompt, seed);
        if let JobRequest::ImageToVideo { duration, .. } = &mut request {
            *duration = Rational::new(89, 24).unwrap();
        }
        if from_text {
            request = from_text_alone(request);
        }
        fal::steered(request, ControlKind::Depth, &map, 0.8)
    };
    let hosts = Loopback::replay(recordings);
    let mut subject = fal_videos(fal::RESTYLE_ENDPOINT, hosts, |prompt| request(prompt, 0));
    subject.others.push(request(fal::PROMPT, 1));
    subject.files = vec![first.clone(), map.clone()];
    subject
}

/// fal by its Endpoint for the depth maps of videos.
fn fal_mapping() -> Subject {
    let depth = |video: &Path| (fal::depth_of(video), vec![video.to_owned()]);
    let input = |link: &str| {
        json!({
            "model": "VDA-Small",
            "colormap": "grayscale",
            "resolution": "auto",
            "max_frames": 2400,
            "side_by_side": false,
            "include_raw_depths": false,
            "video_url": link,
        })
    };
    fal_of_videos(fal::DEPTH_ENDPOINT, depth, input, &[])
}

/// fal by its Endpoint `id` for lip-sync, to one sound. `input` is what it is told
/// beside the links.
fn fal_moving_lips(id: &str, input: Json) -> Subject {
    let (_dir, line) = a_line(Rational::whole(1));
    let lips = |video: &Path| {
        let request = JobRequest::LipSync {
            video: media(video),
            audio: media(&line),
            seed: 0,
        };
        (request, vec![video.to_owned(), line.clone()])
    };
    let (upload, sound_at) = fal::upload_of_a_sound();
    let input = |link: &str| {
        let mut input = input.clone();
        input["video_url"] = link.into();
        input["audio_url"] = sound_at.as_str().into();
        input
    };
    let mut subject = fal_of_videos(id, lips, input, &[upload]);
    let kept = subject.kept.as_ref().unwrap().path().join("line.wav");
    std::fs::copy(&line, &kept).unwrap();
    subject.files.push(kept);
    subject
}

/// fal by its Endpoint `id`, whose Jobs differ in nothing but the video.
/// [`fal::of_videos`] says what the rest is.
fn fal_of_videos(
    id: &str,
    request: impl Fn(&Path) -> (JobRequest, Vec<PathBuf>),
    input: impl Fn(&str) -> Json,
    others: &[Recording],
) -> Subject {
    let of_videos = fal::of_videos(id, &request, input, others);
    let provider = fal::fal_from(&of_videos.config, Some(KEY));
    let of = |at: usize| request(&of_videos.videos[at]).0;
    let kinds = [
        Some(FailureKind::Overloaded),
        Some(FailureKind::RefusedContent),
        None,
        Some(FailureKind::Expired),
    ];
    let failing = kinds.into_iter().enumerate();
    let failing = failing.map(|(at, kind)| (of(at + 3), kind)).collect();
    let (request, others, cancelled) = (of(0), vec![of(1)], of(2));
    Subject {
        fresh: fal::fal_from(&of_videos.config, Some(KEY)),
        endpoint: common::local::endpoint(&*provider, id),
        provider,
        request,
        cancelled,
        others,
        files: of_videos.videos,
        failing,
        kept: Some(of_videos.dir),
        hosts: Some(of_videos.hosts),
    }
}

/// fal by its Endpoint `id` for talking video, of one picture and one sound.
/// `input` is what it is told beside the prompt and the links.
fn fal_talking(id: &str, input: Json) -> Subject {
    let picture = fal::picture();
    let (dir, line) = a_line(Rational::whole(4));
    let recordings = fal::a_picture_and_a_sound(id, |prompt, _, links| {
        let mut input = input.clone();
        input["prompt"] = prompt.into();
        input["image_url"] = links[0].into();
        input["audio_url"] = links[1].into();
        input
    });
    let mut subject = fal_videos(id, Loopback::replay(recordings), |prompt| {
        JobRequest::TalkingVideo {
            image: media(&picture),
            audio: media(&line),
            prompt: Some(prompt.to_owned()),
            seed: 0,
        }
    });
    subject.files = vec![picture.clone(), line.clone()];
    subject.kept = Some(dir);
    subject
}

/// LTX, by a sound and a first image, or `from_text` without one.
fn fal_driven(from_text: bool) -> Subject {
    let first = fal::picture();
    let length = Rational::new(89, 24).unwrap();
    let (dir, line) = a_line(length);
    let recordings = fal::a_picture_and_a_sound(fal::DRIVEN_ENDPOINT, |prompt, seed, links| {
        let mut input = json!({
            "prompt": prompt,
            "video_size": { "width": 1280, "height": 720 },
            "match_audio_length": false,
            "num_frames": 89,
            "fps": 24.0,
            "camera_lora": "none",
            "enable_prompt_expansion": false,
            "audio_strength": 1.0,
            "seed": seed,
            "audio_url": links[1],
        });
        if !from_text {
            input["image_url"] = links[0].into();
        }
        input
    });
    let request = |prompt: &str, seed| {
        let mut request = animation(&first, prompt, seed);
        if from_text {
            request = from_text_alone(request);
        }
        if let JobRequest::ImageToVideo {
            duration, audio, ..
        }
        | JobRequest::TextToVideo {
            duration, audio, ..
        } = &mut request
        {
            (*duration, *audio) = (length, Some(media(&line)));
        }
        request
    };
    let hosts = Loopback::replay(recordings);
    let mut subject = fal_videos(fal::DRIVEN_ENDPOINT, hosts, |prompt| request(prompt, 0));
    subject.others.push(request(fal::PROMPT, 1));
    subject.files = vec![first.clone(), line.clone()];
    subject.kept = Some(dir);
    subject
}

/// A sound that lasts `seconds`, and the folder it is in.
fn a_line(seconds: Rational) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let line = dir.path().join("line.wav");
    let samples = i64::from(common::sounds::RATE) * seconds.num() / i64::from(seconds.den());
    common::sounds::write(
        &line,
        studio_core::SoundLayout::Mono,
        &vec![0.25; samples as usize],
    );
    (dir, line)
}

/// fal by its Endpoint `id` for speech.
fn fal_speaking(id: &str) -> Subject {
    let tone = ["tone.wav"];
    let hosts = Loopback::replay(fal::speeches(id));
    let mut subject = fal_never_blacked_out(id, hosts, |text, _| said_like(&tone, text, 7));
    subject.others = vec![
        said_like(&tone, fal::PROMPT, 8),
        said_like(&tone, "A lighthouse at dawn", 7),
        said_like(&["clicks.mp3"], fal::PROMPT, 7),
    ];
    subject.files = ["tone.wav", "clicks.mp3"].map(fixture).into();
    subject
}

/// [`fal_by`] an Endpoint that makes no stills, and so nothing that can be blacked
/// out.
fn fal_never_blacked_out(
    id: &str,
    hosts: Loopback,
    request: impl Fn(&str, u64) -> JobRequest,
) -> Subject {
    let blacked_out = request("A lighthouse that is blacked out", 0);
    let mut subject = fal_by(id, hosts, request);
    subject
        .failing
        .retain(|(failing, _)| *failing != blacked_out);
    subject
}

/// A request for `seconds` of music.
fn music(prompt: &str, seconds: i64, instrumental: bool, seed: u64) -> JobRequest {
    JobRequest::TextToMusic {
        prompt: prompt.to_owned(),
        duration: Some(Rational::whole(seconds)),
        instrumental,
        seed,
    }
}

/// fal by its Endpoint for music.
fn fal_making_music() -> Subject {
    let recordings = fal::recordings(["fal/music_made", "fal/music_more"]);
    fal_never_blacked_out(
        fal::MUSIC_ENDPOINT,
        Loopback::replay(recordings),
        |prompt, seed| music(prompt, 1, false, seed),
    )
}

/// fal by its Endpoint for the sound that goes with a video.
fn fal_making_foley() -> Subject {
    let video = fal::footage();
    let foley = |prompt: Option<&str>, seed| JobRequest::VideoToAudio {
        video: media(&video),
        prompt: prompt.map(str::to_owned),
        seed,
    };
    let hosts = Loopback::replay(fal::foleys());
    let mut subject = fal_never_blacked_out(fal::FOLEY_ENDPOINT, hosts, |prompt, seed| {
        foley(Some(prompt), seed)
    });
    subject.others.push(foley(None, 0));
    subject.files = vec![video];
    subject
}

/// ElevenLabs by its Endpoint for music.
fn elevenlabs_making_music() -> Subject {
    let hosts = Loopback::replay([Recording::load("elevenlabs/music_made")]);
    let provider = elevenlabs(hosts.port());
    let asked = |prompt: &str| music(prompt, 3, false, 0);
    let strings = "Slow strings, like fog";
    let failing = [
        ("with a bad key", FailureKind::BadKey),
        ("with a limited key", FailureKind::BadKey),
        ("without credit", FailureKind::NoCredit),
        ("on another plan", FailureKind::NoCredit),
        ("too many", FailureKind::Overloaded),
        ("by somebody famous", FailureKind::RefusedContent),
    ];
    Subject {
        fresh: elevenlabs(hosts.port()),
        endpoint: elevenlabs::endpoint_called(&*provider, elevenlabs::MUSIC_ENDPOINT),
        provider,
        request: asked(strings),
        cancelled: asked("Slow strings nobody waits for"),
        others: vec![music(strings, 3, true, 0), music(strings, 4, false, 0)],
        files: Vec::new(),
        failing: failing
            .map(|(why, kind)| (asked(&format!("Slow strings {why}")), Some(kind)))
            .into(),
        kept: None,
        hosts: Some(hosts),
    }
}

/// ElevenLabs by its Endpoint for sound effects, which answers a request with
/// the sound itself.
fn elevenlabs_sounds() -> Subject {
    let recordings = ["elevenlabs/sound_made", "elevenlabs/sounds_more"];
    let hosts = Loopback::replay(recordings.map(Recording::load));
    let provider = elevenlabs(hosts.port());
    let failing = [
        ("with a bad key", FailureKind::BadKey),
        ("with a limited key", FailureKind::BadKey),
        ("without credit", FailureKind::NoCredit),
        ("on another plan", FailureKind::NoCredit),
        ("too many", FailureKind::Overloaded),
        ("that is gone", FailureKind::Unavailable),
        ("in maintenance", FailureKind::Unavailable),
        ("that goes on and on", FailureKind::InvalidRequest),
        ("that is no prompt", FailureKind::InvalidRequest),
    ];
    Subject {
        fresh: elevenlabs(hosts.port()),
        endpoint: elevenlabs::endpoint(&*provider),
        provider,
        request: sound(elevenlabs::PROMPT),
        cancelled: sound("A foghorn nobody waits for"),
        others: vec![
            sound("A foghorn at dawn"),
            sound_of(elevenlabs::PROMPT, Some(Rational::whole(1))),
        ],
        files: Vec::new(),
        failing: failing
            .map(|(why, kind)| (sound(&format!("A foghorn {why}")), Some(kind)))
            .into(),
        kept: None,
        hosts: Some(hosts),
    }
}

/// The test Provider by its Image-to-video Endpoint.
fn animating(forgetful: bool) -> Subject {
    let mut subject = test_provider(forgetful, |prompt, seed| {
        image_to_video("quadrants.png", prompt, seed)
    });
    let another = image_to_video("quadrants.jpg", "A lighthouse at dusk", 7);
    subject.others.push(another);
    subject.files = ["quadrants.png", "quadrants.jpg"].map(fixture).into();
    subject
}

/// `request`, with its camera going `ahead` metres.
fn directed(mut request: JobRequest, ahead: f64) -> JobRequest {
    let dolly = CameraMove {
        direction: MoveDirection::DollyIn,
        amount: Millionths::new(ahead).unwrap(),
        start: Rational::ZERO,
        end: Rational::new(1, 2).unwrap(),
    };
    let path = CameraPath::default().with_moves(&[dolly]).unwrap();
    match &mut request {
        JobRequest::TextToVideo { camera, .. } | JobRequest::ImageToVideo { camera, .. } => {
            *camera = Some(path);
        }
        other => panic!("{other:?} has no camera"),
    }
    request
}

/// The test Provider by its Endpoint `id`, one of those that take a camera.
fn following_a_camera(id: &str) -> Subject {
    let mut subject = test_provider(false, |prompt, seed| {
        directed(text_to_video(prompt, seed), 2.0)
    });
    let unsteered = text_to_video("A lighthouse at dusk", 7);
    subject.others.push(unsteered);
    if id == CAMERA_PATH_ENDPOINT {
        // One that is only told of the Move isn't told how far it goes.
        let further = directed(text_to_video("A lighthouse at dusk", 7), 3.0);
        subject.others.push(further);
    }
    let mut endpoints = subject.provider.endpoints().into_iter();
    subject.endpoint = endpoints.find(|e| e.id.0 == id).unwrap();
    subject
}

/// `request`, showing Ana from two sides and, if there are to be `two`, Rex.
fn showing(request: JobRequest, two: bool) -> JobRequest {
    let ana = ["quadrants.png", "quadrants.jpg"].map(fixture);
    let rex = [fal::picture()];
    let shown: [(&str, &[PathBuf]); 2] = [("Ana", &ana), ("Rex", &rex)];
    fal::showing(request, &shown[..1 + usize::from(two)])
}

/// The test Provider by its Endpoint `id`, one of those that take Characters,
/// for what `request` asks for.
fn recognising(id: &str, request: fn(&str, u64) -> JobRequest) -> Subject {
    let mut subject = test_provider(false, request);
    let mut endpoints = subject.provider.endpoints().into_iter();
    subject.endpoint = endpoints.find(|e| e.id.0 == id).unwrap();
    let two = subject.endpoint.limits.characters.most > 1;
    let show = |request: &JobRequest| showing(request.clone(), two);
    subject.request = show(&subject.request);
    subject.cancelled = show(&subject.cancelled);
    subject.others = subject.others.iter().map(show).collect();
    for (failing, _) in &mut subject.failing {
        *failing = show(failing);
    }
    let mut turned = subject.request.clone();
    let mut renamed = subject.request.clone();
    for (request, is_turned) in [(&mut turned, true), (&mut renamed, false)] {
        if let JobRequest::TextToVideo { characters, .. }
        | JobRequest::TextToImage { characters, .. }
        | JobRequest::ImageToVideo { characters, .. } = request
        {
            match is_turned {
                true => characters[0].images.reverse(),
                false => characters[0].name = "Anna".to_owned(),
            }
        }
    }
    subject.others.extend([turned, renamed]);
    subject.files = ["quadrants.png", "quadrants.jpg"].map(fixture).into();
    subject.files.push(fal::picture());
    subject
}

/// `text`, said in one of the test Provider's own voices.
fn said_by(voice: &str, text: &str, seed: u64) -> JobRequest {
    JobRequest::TextToSpeech {
        text: text.to_owned(),
        voice: VoiceSource::Id(voice.to_owned()),
        language: Some("en".to_owned()),
        seed,
    }
}

/// `text`, said in the voice heard in these fixtures.
fn said_like(files: &[&str], text: &str, seed: u64) -> JobRequest {
    let sounds = files.iter().map(|file| media(&fixture(file)));
    JobRequest::TextToSpeech {
        text: text.to_owned(),
        voice: VoiceSource::References(sounds.collect()),
        language: None,
        seed,
    }
}

/// The test Provider speaking in a voice of its own.
fn speaking_by_id() -> Subject {
    let mut subject = test_provider(false, |text, seed| said_by("mara", text, seed));
    let mut endpoints = subject.provider.endpoints().into_iter();
    subject.endpoint = endpoints.find(|e| e.id.0 == VOICES_ENDPOINT).unwrap();
    let in_another = said_by("bo", "A lighthouse at dusk", 7);
    subject.others.push(in_another);
    subject
}

/// The test Provider speaking in a voice it hears in two sounds.
fn speaking_by_sounds() -> Subject {
    let mut subject = test_provider(false, |text, seed| {
        said_like(&["tone.wav", "clicks.flac"], text, seed)
    });
    let mut endpoints = subject.provider.endpoints().into_iter();
    subject.endpoint = endpoints.find(|e| e.id.0 == SPEECH_ENDPOINT).unwrap();
    let less = said_like(&["tone.wav"], "A lighthouse at dusk", 7);
    subject.others.push(less);
    subject.files = ["tone.wav", "clicks.flac"].map(fixture).into();
    subject
}

/// The test Provider making music of a second and a half, instrumental or not.
fn making_music() -> Subject {
    let music = |duration, instrumental| JobRequest::TextToMusic {
        prompt: "A lighthouse at dusk".to_owned(),
        duration,
        instrumental,
        seed: 7,
    };
    let length = Rational::new(3, 2).ok();
    let mut subject = test_provider(false, |prompt, seed| JobRequest::TextToMusic {
        prompt: prompt.to_owned(),
        duration: Rational::new(3, 2).ok(),
        instrumental: true,
        seed,
    });
    subject
        .others
        .extend([music(length, false), music(Some(Rational::whole(2)), true)]);
    subject
}

/// The test Provider making the sound that goes with a video.
fn making_foley() -> Subject {
    let foley = |file: &str, prompt: Option<&str>, seed| JobRequest::VideoToAudio {
        video: media(&fixture(file)),
        prompt: prompt.map(str::to_owned),
        seed,
    };
    let mut subject = test_provider(false, |prompt, seed| JobRequest::VideoToAudio {
        video: media(&fixture("counter-vp9.webm")),
        prompt: Some(prompt.to_owned()),
        seed,
    });
    subject.others.extend([
        foley("counter-vp9.webm", None, 7),
        foley("counter-h264.mp4", Some("A lighthouse at dusk"), 7),
    ]);
    let files = ["counter-vp9.webm", "counter-h264.mp4"];
    subject.files = files.map(fixture).into();
    subject
}

/// The test Provider moving the lips in a video of a second to a sound that is
/// as long.
fn syncing_lips() -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    let samples = |level, count| vec![level; count];
    let second = RATE as usize;
    for (name, prompt) in [("harbour.webm", "A harbour"), ("quay.webm", "A quay")] {
        write_video(&file(name), prompt, &samples(0.5, second / 2));
    }
    for (name, level, count) in [
        ("line.wav", 0.25, second),
        ("other.wav", -0.25, second),
        ("short.wav", 0.25, second / 2),
    ] {
        write(&file(name), SoundLayout::Mono, &samples(level, count));
    }
    let lips = |video: &str, audio: &str, seed| JobRequest::LipSync {
        video: media(&file(video)),
        audio: media(&file(audio)),
        seed,
    };
    let asked = lips("harbour.webm", "line.wav", 7);
    let by_id = test_provider(false, text_to_video);
    Subject {
        endpoint: common::local::endpoint(&*by_id.provider, LIP_SYNC_ENDPOINT),
        request: asked.clone(),
        cancelled: asked,
        others: vec![
            lips("harbour.webm", "line.wav", 8),
            lips("harbour.webm", "other.wav", 7),
            lips("quay.webm", "line.wav", 7),
        ],
        files: [
            "harbour.webm",
            "quay.webm",
            "line.wav",
            "other.wav",
            "short.wav",
        ]
        .map(file)
        .into(),
        failing: vec![(
            lips("harbour.webm", "short.wav", 7),
            Some(FailureKind::InvalidRequest),
        )],
        kept: Some(dir),
        ..by_id
    }
}

/// The test Provider making videos driven by sound.
fn driving_audio(from_image: bool) -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let sound = |name: &str, secs: i64, level: f32| {
        let path = dir.path().join(name);
        let samples = vec![level; common::sounds::RATE as usize * secs as usize];
        common::sounds::write(&path, studio_core::SoundLayout::Mono, &samples);
        path
    };
    let line = sound("line.wav", 2, 0.25);
    let other = sound("other.wav", 2, 0.45);
    let short = sound("short.wav", 1, 0.25);
    let build = |prompt: &str, audio: &Path, seed: u64| {
        let mut req = if from_image {
            image_to_video("quadrants.png", prompt, seed)
        } else {
            text_to_video(prompt, seed)
        };
        match &mut req {
            JobRequest::TextToVideo {
                duration,
                audio: slot,
                ..
            }
            | JobRequest::ImageToVideo {
                duration,
                audio: slot,
                ..
            } => {
                *duration = Rational::whole(2);
                *slot = Some(media(audio));
            }
            _ => unreachable!(),
        }
        req
    };
    let by_id = test_provider(false, text_to_video);
    let request = build("A lighthouse at dusk", &line, 7);
    let mut files = vec![line.clone(), other.clone(), short.clone()];
    if from_image {
        files.push(fixture("quadrants.png"));
    }
    Subject {
        endpoint: common::local::endpoint(&*by_id.provider, DRIVING_AUDIO_ENDPOINT),
        request: request.clone(),
        cancelled: request,
        others: vec![
            build("A lighthouse at dusk", &line, 8),
            build("A lighthouse at dawn", &line, 7),
            build("A lighthouse at dusk", &other, 7),
        ],
        files,
        failing: vec![(
            build("A lighthouse at dusk", &short, 7),
            Some(FailureKind::InvalidRequest),
        )],
        kept: Some(dir),
        ..by_id
    }
}

/// The test Provider having stills say what is heard in a sound.
fn talking() -> Subject {
    let talk = |image: &str, sound: &str, prompt: Option<&str>| JobRequest::TalkingVideo {
        image: media(&ml_fixture(image)),
        audio: media(&fixture(sound)),
        prompt: prompt.map(str::to_owned),
        seed: 7,
    };
    let mut subject = test_provider(false, |prompt, seed| JobRequest::TalkingVideo {
        image: media(&ml_fixture("rembrandt.png")),
        audio: media(&fixture("clicks.flac")),
        prompt: Some(prompt.to_owned()),
        seed,
    });
    subject.others.extend([
        talk("rembrandt.png", "clicks.flac", None),
        talk("rembrandt.png", "clicks.mp3", Some("A lighthouse at dusk")),
        talk(
            "pose/image.png",
            "clicks.flac",
            Some("A lighthouse at dusk"),
        ),
    ]);
    let images = ["rembrandt.png", "pose/image.png"].map(ml_fixture);
    let sounds = ["clicks.flac", "clicks.mp3"].map(fixture);
    subject.files = images.into_iter().chain(sounds).collect();
    subject
}

/// The test Provider making a `kind` of what is seen in images, from the `views`
/// too that its `endpoint` takes.
fn making_three_d(endpoint: &str, kind: ThreeDKind, views: &[SideView]) -> Subject {
    let dir = tempfile::tempdir().unwrap();
    let [front, other, left, back, right] = [64, 72, 80, 88, 96].map(|size| {
        let name = size.to_string();
        common::faces::still_of(dir.path(), &name, (size, size), &[])
    });
    let of = |front: &Path, sides: &[(SideView, &Path)], seed| {
        let sides = sides.iter().map(|(view, image)| SideImage {
            view: *view,
            image: media(image),
        });
        JobRequest::ImageTo3D {
            front: media(front),
            sides: sides.collect(),
            kind,
            pbr_materials: false,
            seed,
        }
    };
    let mut files = Vec::from([&front, &other, &left, &back, &right].map(PathBuf::clone));
    // It has no prompt to script it with.
    let mut scripted = |markers: String| {
        let file = dir.path().join(format!("scripted-{}.png", files.len()));
        let bytes = marked(&std::fs::read(&front).unwrap(), &markers);
        std::fs::write(&file, bytes).unwrap();
        files.push(file.clone());
        of(&file, &[], 7)
    };
    let typed = FailureKind::ALL.into_iter().flat_map(|kind| {
        [fail_marker(kind), refuse_marker(kind)].map(|marker| (marker, Some(kind)))
    });
    let typed = typed.chain([(FAIL_MARKER.to_owned(), None)]);
    let failing = Vec::from_iter(typed.map(|(marker, kind)| (scripted(marker), kind)));
    let sides = views.iter().map(|view| match view {
        SideView::Left => (*view, left.as_path()),
        SideView::Back => (*view, back.as_path()),
        SideView::Right => (*view, right.as_path()),
    });
    let seen = Vec::from_iter(sides);
    let fewer = (!seen.is_empty()).then(|| of(&front, &seen[1..], 7));
    let asked = of(&front, &seen, 7);
    let by_id = test_provider(false, text_to_video);
    Subject {
        endpoint: common::local::endpoint(&*by_id.provider, endpoint),
        request: asked.clone(),
        cancelled: asked,
        others: [of(&front, &seen, 8), of(&other, &seen, 7)]
            .into_iter()
            .chain(fewer)
            .collect(),
        files,
        failing,
        kept: Some(dir),
        ..by_id
    }
}

/// The user's only Provider Key.
struct TestKey;

impl KeyReader for TestKey {
    fn read(&self, _: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        Ok(Some(ProviderKey::parse(KEY).unwrap()))
    }
}

/// The test Provider cloning the voice heard in two sounds.
fn cloning() -> Subject {
    let request = |files: &[&str], name: &str| {
        let sounds = files.iter().map(|file| media(&fixture(file)));
        JobRequest::VoiceClone {
            name: name.to_owned(),
            references: sounds.collect(),
        }
    };
    let mut subject = test_provider(false, |name, _| JobRequest::VoiceClone {
        name: name.to_owned(),
        references: ["tone.wav", "clicks.flac"]
            .map(|file| media(&fixture(file)))
            .into(),
    });
    assert_eq!(subject.endpoint.id.0, VOICE_CLONE_ENDPOINT);
    subject.others = vec![
        request(&["tone.wav", "clicks.flac"], "Somebody else"),
        request(&["tone.wav"], "A lighthouse at dusk"),
    ];
    subject.files = ["tone.wav", "clicks.flac"].map(fixture).into();
    subject
}

/// The test Provider finding the words of a text in a sound.
fn aligning() -> Subject {
    let in_sound = |file: &str, text: &str| JobRequest::Alignment {
        audio: media(&fixture(file)),
        text: text.to_owned(),
    };
    let mut subject = test_provider(false, |text, _| JobRequest::Alignment {
        audio: media(&fixture("tone.wav")),
        text: text.to_owned(),
    });
    assert_eq!(subject.endpoint.id.0, ALIGNMENT_ENDPOINT);
    subject.others = vec![
        in_sound("tone.wav", "A lighthouse at dawn"),
        in_sound("clicks.flac", "A lighthouse at dusk"),
    ];
    subject.files = ["tone.wav", "clicks.flac"].map(fixture).into();
    subject
}

/// ElevenLabs by its Endpoint called `id`, which answers as in `recordings`
/// say, for what `request` makes of some sounds and a text. It is `failing` for
/// these texts.
fn elevenlabs_hearing<const N: usize>(
    id: &str,
    recordings: &[&str],
    request: fn(&[&str], &str) -> JobRequest,
    [text, other, cancelled]: [&str; 3],
    others: &[&str],
    failing: [(&str, FailureKind); N],
) -> Subject {
    let recordings = recordings
        .iter()
        .map(|name| Recording::load(&format!("elevenlabs/{name}")));
    let hosts = Loopback::replay(recordings);
    let provider = elevenlabs(hosts.port());
    Subject {
        fresh: elevenlabs(hosts.port()),
        endpoint: elevenlabs::endpoint_called(&*provider, id),
        provider,
        request: request(&["tone.wav"], text),
        cancelled: request(&["tone.wav"], cancelled),
        others: vec![request(&["tone.wav"], other), request(others, text)],
        files: ["tone.wav", "clicks.flac"].map(fixture).into(),
        failing: failing
            .map(|(why, kind)| (request(&["tone.wav"], why), Some(kind)))
            .into(),
        kept: None,
        hosts: Some(hosts),
    }
}

fn elevenlabs_cloning() -> Subject {
    elevenlabs_hearing(
        "elevenlabs/instant-voice-clone",
        &["voice_cloned", "voices_cloned_more"],
        |files, name| JobRequest::VoiceClone {
            name: name.to_owned(),
            references: files.iter().map(|file| media(&fixture(file))).collect(),
        },
        ["Ada", "Bram", "Ada whom nobody waits for"],
        &["tone.wav", "clicks.flac"],
        [
            ("Ada without a plan", FailureKind::NoCredit),
            ("Ada in a whisper", FailureKind::InvalidRequest),
            ("Ada with a limited key", FailureKind::BadKey),
            ("Ada at a busy hour", FailureKind::Overloaded),
        ],
    )
}

fn elevenlabs_aligning() -> Subject {
    elevenlabs_hearing(
        "elevenlabs/forced-alignment",
        &["sound_aligned"],
        |files, text| JobRequest::Alignment {
            audio: media(&fixture(files[0])),
            text: text.to_owned(),
        },
        [
            "A lighthouse at dusk",
            "A lighthouse at dawn",
            "A lighthouse that nobody waits for",
        ],
        &["clicks.flac"],
        [
            ("No words fit this", FailureKind::InvalidRequest),
            ("No credit is left", FailureKind::NoCredit),
            ("[sighs]", FailureKind::InvalidRequest),
        ],
    )
}

/// `request`, steered by as many maps as `endpoint` takes, one of each file
/// in `files`.
fn laid_out(
    mut request: JobRequest,
    endpoint: &EndpointDescriptor,
    files: &[PathBuf],
) -> JobRequest {
    let takes = &endpoint.limits.controls;
    let kinds = match &request {
        JobRequest::TextToImage { .. } => &takes.images,
        _ => &takes.videos,
    };
    let kinds = kinds.iter().take(takes.most as usize);
    let maps = kinds.zip(files).map(|(&kind, file)| ControlMap {
        kind,
        strength: takes.strength.map(|range| range.auto),
        media: media(file),
    });
    match &mut request {
        JobRequest::TextToVideo { controls, .. }
        | JobRequest::TextToImage { controls, .. }
        | JobRequest::ImageToVideo { controls, .. } => *controls = maps.collect(),
        other => panic!("{other:?} follows no map"),
    }
    request
}

/// The test Provider by its Endpoint `id`, one of those that take Control
/// Maps, for what `request` asks for.
fn following_maps(id: &str, request: fn(&str, u64) -> JobRequest) -> Subject {
    let maps = ["quadrants.png", "quadrants.jpg"];
    following(id, request, maps)
}

/// As [`following_maps`], for a video, which is steered by videos.
fn following_moving_maps(id: &str, request: fn(&str, u64) -> JobRequest) -> Subject {
    let maps = ["counter-vp9.webm", "counter-h264.mp4"];
    following(id, request, maps)
}

fn following(id: &str, request: fn(&str, u64) -> JobRequest, maps: [&str; 2]) -> Subject {
    let mut subject = test_provider(false, request);
    let mut endpoints = subject.provider.endpoints().into_iter();
    subject.endpoint = endpoints.find(|e| e.id.0 == id).unwrap();
    let maps: Vec<PathBuf> = maps.map(fixture).into();
    let steer = |request: &JobRequest| laid_out(request.clone(), &subject.endpoint, &maps);
    let swapped: Vec<PathBuf> = maps.iter().rev().cloned().collect();
    let by_another = laid_out(subject.request.clone(), &subject.endpoint, &swapped);
    subject.request = steer(&subject.request);
    subject.cancelled = steer(&subject.cancelled);
    subject.others = subject.others.iter().map(steer).collect();
    for (failing, _) in &mut subject.failing {
        *failing = steer(failing);
    }
    subject.others.push(by_another);
    subject.files = maps;
    if let JobRequest::ImageToVideo { .. } = &subject.request {
        subject.files.push(fixture("quadrants.png"));
    }
    subject
}

/// The local Provider by its Endpoint for depth, on fixture weights that were
/// downloaded and checked as real ones are. It maps `file`, and `other`.
fn mapping_depth(file: PathBuf, other: PathBuf) -> Subject {
    let local = Local::with_depth();
    let provider = local.provider();
    let id = fixtures::DEPTH;
    let depth = |file: &Path| JobRequest::DepthEstimation { media: media(file) };
    let sound = fixture("tone.wav");
    Subject {
        fresh: local.provider(),
        endpoint: common::local::endpoint(&*provider, id),
        provider,
        request: depth(&file),
        cancelled: depth(&file),
        others: vec![depth(&other)],
        failing: vec![(depth(&sound), Some(FailureKind::InvalidRequest))],
        files: vec![file, other, sound],
        hosts: None,
        kept: Some(local.dir),
    }
}

fn mapping_an_image() -> Subject {
    mapping_depth(depth_fixture("image.png"), fixture("quadrants.jpg"))
}

fn mapping_a_video() -> Subject {
    mapping_depth(fixture("counter-vp9.webm"), fixture("counter-h264.mp4"))
}

/// The local Provider by its Endpoint for the faces in an image or a video, on
/// YuNet's real weights.
fn detecting_faces() -> Subject {
    let local = Local::with_face_detection();
    let provider = local.provider();
    let faces = |file: &Path| JobRequest::FaceDetection { media: media(file) };
    let photo = ml_fixture("rembrandt.png");
    let (nobody, video) = (fixture("quadrants.jpg"), fixture("counter-vp9.webm"));
    let sound = fixture("tone.wav");
    Subject {
        fresh: local.provider(),
        endpoint: common::local::endpoint(&*provider, studio_ml::local::YUNET),
        provider,
        request: faces(&photo),
        cancelled: faces(&photo),
        others: vec![faces(&nobody), faces(&video)],
        failing: vec![(faces(&sound), Some(FailureKind::InvalidRequest))],
        files: vec![photo, nobody, video, sound],
        hosts: None,
        kept: Some(local.dir),
    }
}

/// The local Provider by its Endpoint for what tells a face from others, on
/// fixture weights.
fn embedding_faces() -> Subject {
    let local = Local::with_face_embedding();
    let provider = local.provider();
    let embedding = |file: &Path, landmarks| JobRequest::FaceEmbedding {
        crop: media(file),
        landmarks,
    };
    let (photo, other) = (ml_fixture("rembrandt.png"), fixture("quadrants.jpg"));
    let video = fixture("counter-vp9.webm");
    let face = rembrandts_landmarks();
    let tilted = FaceLandmarks {
        nose: face.left_eye,
        ..face
    };
    let nowhere = [face.nose; 5].into();
    let id = studio_ml::weights::fixtures::FACE;
    Subject {
        fresh: local.provider(),
        endpoint: common::local::endpoint(&*provider, id),
        provider,
        request: embedding(&photo, face),
        cancelled: embedding(&photo, face),
        others: vec![embedding(&other, face), embedding(&photo, tilted)],
        failing: vec![
            (embedding(&video, face), Some(FailureKind::InvalidRequest)),
            (
                embedding(&photo, nowhere),
                Some(FailureKind::InvalidRequest),
            ),
        ],
        files: vec![photo, other, video],
        hosts: None,
        kept: Some(local.dir),
    }
}

/// The local Provider by its Endpoint for Pose Tracks, on fixture weights.
fn estimating_poses() -> Subject {
    let local = Local::with_pose_estimation();
    let provider = local.provider();
    let poses = |file: &Path| JobRequest::PoseEstimation { media: media(file) };
    let people = ml_fixture("pose/image.png");
    let (nobody, video) = (ml_fixture("rembrandt.png"), fixture("counter-vp9.webm"));
    let sound = fixture("tone.wav");
    Subject {
        fresh: local.provider(),
        endpoint: common::local::endpoint(&*provider, fixtures::POSE),
        provider,
        request: poses(&people),
        cancelled: poses(&people),
        others: vec![poses(&nobody), poses(&video)],
        failing: vec![(poses(&sound), Some(FailureKind::InvalidRequest))],
        files: vec![people, nobody, video, sound],
        hosts: None,
        kept: Some(local.dir),
    }
}

/// The local Provider by its Endpoint for pictures with the build `id`, on
/// fixture weights too.
fn making_pictures(id: &str) -> Subject {
    let local = Local::with(&common::local::picture_manifest(id));
    let provider = local.provider();
    let picture = text_to_image("A lighthouse at dusk", 7);
    Subject {
        fresh: local.provider(),
        endpoint: common::local::endpoint(&*provider, id),
        provider,
        request: picture.clone(),
        cancelled: picture,
        others: vec![
            text_to_image("A lighthouse at dusk", 8),
            text_to_image("A lighthouse at dawn", 7),
        ],
        // It has no input to fail on, and refuses no prompt.
        failing: Vec::new(),
        files: Vec::new(),
        hosts: None,
        kept: Some(local.dir),
    }
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

contract_suite!(the_test_provider, test_provider(false, text_to_video));
contract_suite!(
    the_forgetful_test_provider,
    test_provider(true, text_to_video)
);
contract_suite!(
    the_test_provider_making_images,
    test_provider(false, text_to_image)
);
contract_suite!(
    the_test_provider_making_sounds,
    test_provider(false, |prompt, seed| JobRequest::TextToSoundEffect {
        prompt: prompt.to_owned(),
        duration: Rational::new(1, 2).ok(),
        seed,
    })
);
contract_suite!(the_test_provider_making_music, making_music());
contract_suite!(the_test_provider_making_foley, making_foley());
input_suite!(the_test_provider_given_a_video_to_hear, making_foley());
contract_suite!(the_test_provider_syncing_lips, syncing_lips());
input_suite!(the_test_provider_given_a_video_and_a_line, syncing_lips());
contract_suite!(the_test_provider_having_a_still_talk, talking());
input_suite!(the_test_provider_given_a_still_and_a_line, talking());
contract_suite!(
    the_test_provider_making_a_mesh_of_every_view,
    making_three_d(MESH_OF_VIEWS_ENDPOINT, ThreeDKind::Mesh, &SideView::ALL)
);
input_suite!(
    the_test_provider_given_every_view,
    making_three_d(MESH_OF_VIEWS_ENDPOINT, ThreeDKind::Mesh, &SideView::ALL)
);
contract_suite!(
    the_test_provider_making_a_splat,
    making_three_d(SPLAT_ENDPOINT, ThreeDKind::Splat, &[])
);
contract_suite!(fal_making_a_splat_of_a_front, fal_making_a_splat());
input_suite!(fal_given_the_front_of_a_splat, fal_making_a_splat());
contract_suite!(fal_making_a_mesh_of_a_front, fal_making_a_mesh());
contract_suite!(
    fal_making_a_mesh_as_large_as_it_is,
    fal_making_a_mesh_in_metres()
);
contract_suite!(
    fal_making_a_mesh_of_a_list,
    fal_making_a_mesh_of_listed_views()
);
contract_suite!(
    fal_making_a_mesh_of_every_field,
    fal_making_a_mesh_of_named_views()
);
input_suite!(fal_given_every_view, fal_making_a_mesh_of_named_views());
contract_suite!(the_test_provider_speaking_by_id, speaking_by_id());
contract_suite!(the_test_provider_speaking_by_sounds, speaking_by_sounds());
input_suite!(
    the_test_provider_given_sounds_of_a_voice,
    speaking_by_sounds()
);
contract_suite!(the_test_provider_aligning, aligning());
input_suite!(the_test_provider_given_a_sound_to_align, aligning());
contract_suite!(the_test_provider_cloning, cloning());
input_suite!(the_test_provider_given_sounds_to_clone, cloning());

#[tokio::test]
async fn the_test_provider_looks_after_its_clones() {
    a_clone_is_in_the_account_of_the_key_and_is_removed_from_no_other(cloning()).await;
}
contract_suite!(the_test_provider_animating, animating(false));
contract_suite!(
    the_test_provider_following_a_camera_path,
    following_a_camera(CAMERA_PATH_ENDPOINT)
);
contract_suite!(
    the_test_provider_told_camera_moves,
    following_a_camera(CAMERA_MOVES_ENDPOINT)
);
camera_suite!(
    the_test_provider_takes_a_camera_path,
    following_a_camera(CAMERA_PATH_ENDPOINT)
);
camera_suite!(
    the_test_provider_takes_a_camera_move,
    following_a_camera(CAMERA_MOVES_ENDPOINT)
);
camera_suite!(
    the_test_provider_takes_a_camera_in_words,
    test_provider(false, text_to_video)
);
camera_suite!(
    the_test_provider_animating_takes_a_camera_in_words,
    animating(false)
);
camera_suite!(fal_filming_takes_a_camera_in_words, fal_filming());
contract_suite!(
    the_test_provider_following_control_maps,
    following_maps(CONTROL_MAPS_ENDPOINT, text_to_image)
);
input_suite!(
    the_test_provider_given_control_maps,
    following_maps(CONTROL_MAPS_ENDPOINT, text_to_image)
);
contract_suite!(
    the_test_provider_following_a_layout,
    following_maps(LAYOUT_ENDPOINT, text_to_image)
);
contract_suite!(
    the_test_provider_making_video_by_control_maps,
    following_moving_maps(CONTROL_MAPS_ENDPOINT, |prompt, seed| {
        image_to_video("quadrants.png", prompt, seed)
    })
);
input_suite!(
    the_test_provider_given_moving_control_maps,
    following_moving_maps(CONTROL_MAPS_ENDPOINT, |prompt, seed| {
        image_to_video("quadrants.png", prompt, seed)
    })
);
control_suite!(
    the_test_provider_takes_control_maps_beside_a_first_image,
    following_moving_maps(CONTROL_MAPS_ENDPOINT, |prompt, seed| {
        image_to_video("quadrants.png", prompt, seed)
    })
);
control_suite!(
    the_test_provider_takes_one_layout_for_a_video,
    following_moving_maps(LAYOUT_ENDPOINT, text_to_video)
);
control_suite!(
    the_test_provider_takes_control_maps_for_a_still,
    following_maps(CONTROL_MAPS_ENDPOINT, text_to_image)
);
control_suite!(
    the_test_provider_takes_one_layout_for_a_still,
    following_maps(LAYOUT_ENDPOINT, text_to_image)
);
contract_suite!(
    the_test_provider_showing_characters,
    recognising(CHARACTERS_ENDPOINT, text_to_image)
);
input_suite!(
    the_test_provider_given_characters,
    recognising(CHARACTERS_ENDPOINT, text_to_video)
);
contract_suite!(
    the_test_provider_showing_a_character_from_two_sides,
    recognising(CHARACTER_VIEWS_ENDPOINT, text_to_video)
);
character_suite!(
    the_test_provider_takes_characters_for_a_still,
    recognising(CHARACTERS_ENDPOINT, text_to_image)
);
character_suite!(
    the_test_provider_takes_characters_for_a_video,
    recognising(CHARACTERS_ENDPOINT, text_to_video)
);
character_suite!(
    the_test_provider_takes_characters_beside_a_first_image,
    recognising(CHARACTERS_ENDPOINT, |prompt, seed| {
        image_to_video("quadrants.png", prompt, seed)
    })
);
character_suite!(
    the_test_provider_takes_a_character_from_two_sides,
    recognising(CHARACTER_VIEWS_ENDPOINT, text_to_image)
);
camera_suite!(fal_animating_takes_a_camera_in_words, fal_animating());
input_suite!(the_test_provider_given_an_image, animating(false));
input_suite!(the_forgetful_test_provider_given_an_image, animating(true));
contract_suite!(the_local_provider_mapping_an_image, mapping_an_image());
input_suite!(the_local_provider_given_an_image, mapping_an_image());
contract_suite!(the_local_provider_mapping_a_video, mapping_a_video());
input_suite!(the_local_provider_given_a_video, mapping_a_video());
contract_suite!(
    the_local_provider_making_pictures,
    making_pictures(fixtures::Z_IMAGE)
);
contract_suite!(
    the_local_provider_making_pictures_in_8_bits,
    making_pictures(fixtures::Z_IMAGE_Q8)
);
contract_suite!(
    the_local_provider_making_pictures_in_4_bits,
    making_pictures(fixtures::Z_IMAGE_Q4)
);
contract_suite!(the_local_provider_detecting_faces, detecting_faces());
input_suite!(
    the_local_provider_given_a_photo_to_find_faces_in,
    detecting_faces()
);
contract_suite!(the_local_provider_embedding_faces, embedding_faces());
input_suite!(the_local_provider_given_a_face_crop, embedding_faces());
contract_suite!(the_local_provider_estimating_poses, estimating_poses());
input_suite!(
    the_local_provider_given_a_picture_of_people,
    estimating_poses()
);
contract_suite!(fal_making_stills, fal_stills());
contract_suite!(fal_making_videos, fal_filming());
contract_suite!(fal_animating_a_picture, fal_animating());
input_suite!(fal_given_a_picture, fal_animating());
contract_suite!(fal_making_a_still_of_characters, fal_drawing_characters());
input_suite!(fal_given_characters_for_a_still, fal_drawing_characters());
contract_suite!(fal_animating_a_character, fal_animating_a_character());
input_suite!(
    fal_given_a_picture_and_a_character,
    fal_animating_a_character()
);
contract_suite!(fal_filming_a_character, fal_filming_a_character());
input_suite!(fal_given_a_character, fal_filming_a_character());
contract_suite!(
    fal_filming_a_character_by_references,
    fal_filming_a_character_by_references()
);
input_suite!(
    fal_given_references,
    fal_filming_a_character_by_references()
);
contract_suite!(fal_animating_undirected, fal_animating_undirected());
input_suite!(fal_given_a_picture_to_go_into, fal_animating_undirected());
contract_suite!(fal_drawing_by_a_map, fal_drawing_by_a_map());
input_suite!(fal_given_a_map, fal_drawing_by_a_map());
contract_suite!(fal_restyling_from_an_image, fal_restyling(false));
input_suite!(fal_given_an_image_and_a_moving_map, fal_restyling(false));
contract_suite!(fal_restyling_from_text, fal_restyling(true));
input_suite!(fal_given_a_moving_map, fal_restyling(true));
contract_suite!(fal_mapping_a_video, fal_mapping());
input_suite!(fal_given_a_video, fal_mapping());
contract_suite!(
    fal_speaking_like_somebody,
    fal_speaking(fal::SPEECH_ENDPOINT)
);
input_suite!(fal_given_a_voice, fal_speaking(fal::SPEECH_ENDPOINT));
contract_suite!(
    fal_turbo_speaking_like_somebody,
    fal_speaking(fal::TURBO_SPEECH_ENDPOINT)
);
input_suite!(
    fal_turbo_given_a_voice,
    fal_speaking(fal::TURBO_SPEECH_ENDPOINT)
);
contract_suite!(
    the_test_provider_making_video_driven_by_sound,
    driving_audio(false)
);
input_suite!(the_test_provider_given_driving_sound, driving_audio(false));
contract_suite!(
    the_test_provider_animating_driven_by_sound,
    driving_audio(true)
);
input_suite!(
    the_test_provider_given_image_and_driving_sound,
    driving_audio(true)
);

#[tokio::test]
async fn driving_audio_endpoints_and_plain_endpoints_refuse_each_others_requests() {
    let subject = driving_audio(false);
    let plain_req = text_to_video("A lighthouse at dusk", 7);
    let plain_ws = subject.workspace(&plain_req);
    let err = subject
        .provider
        .submit(&subject.endpoint, &plain_req, &plain_ws.workspace)
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported { .. }), "{err:?}");

    let plain_ep = common::local::endpoint(&*subject.provider, studio_ml::test_provider::ENDPOINT);
    let driven_ws = subject.workspace(&subject.request);
    let err = subject
        .provider
        .submit(&plain_ep, &subject.request, &driven_ws.workspace)
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported { .. }), "{err:?}");
}

contract_suite!(
    fal_moving_lips_best,
    fal_moving_lips(fal::LIP_SYNC_ENDPOINT, json!({ "sync_mode": "silence" }))
);
input_suite!(
    fal_given_a_video_and_a_line,
    fal_moving_lips(fal::LIP_SYNC_ENDPOINT, json!({ "sync_mode": "silence" }))
);
contract_suite!(
    fal_moving_lips_for_less,
    fal_moving_lips(
        fal::CHEAPER_LIP_SYNC_ENDPOINT,
        json!({ "model": "lipsync-2", "sync_mode": "silence" }),
    )
);
contract_suite!(
    fal_having_a_still_talk,
    fal_talking(fal::TALKING_ENDPOINT, json!({}))
);
input_suite!(
    fal_given_a_still_and_a_line,
    fal_talking(fal::TALKING_ENDPOINT, json!({}))
);
contract_suite!(
    fal_having_a_still_say_a_short_line,
    fal_talking(
        fal::SHORT_TALKING_ENDPOINT,
        json!({ "resolution": "1080p", "turbo_mode": false }),
    )
);
contract_suite!(fal_animating_driven_by_sound, fal_driven(false));
input_suite!(fal_given_an_image_and_driving_sound, fal_driven(false));
contract_suite!(fal_filming_driven_by_sound, fal_driven(true));
contract_suite!(fal_composing, fal_making_music());
contract_suite!(fal_making_foley_for_a_video, fal_making_foley());
input_suite!(fal_given_a_video_for_foley, fal_making_foley());
contract_suite!(elevenlabs_composing, elevenlabs_making_music());
contract_suite!(elevenlabs_making_sounds, elevenlabs_sounds());
contract_suite!(elevenlabs_cloning_a_voice, elevenlabs_cloning());
input_suite!(elevenlabs_given_sounds_to_clone, elevenlabs_cloning());

#[tokio::test]
async fn elevenlabs_looks_after_its_clones() {
    a_clone_is_in_the_account_of_the_key_and_is_removed_from_no_other(elevenlabs_cloning()).await;
}
contract_suite!(elevenlabs_finding_words, elevenlabs_aligning());
input_suite!(elevenlabs_given_a_sound_to_align, elevenlabs_aligning());
