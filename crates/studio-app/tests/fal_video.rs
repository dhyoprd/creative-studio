//! Ticket #120: videos made on fal, from text or a picture. A prompt becomes a
//! still and the still a video, in process and over JSON-RPC against the real
//! `studio-app --headless`; and what the adapter promises about the user's
//! media: what is uploaded, how often, and who hears of its link. A server on
//! this machine stands in for fal.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::fal::{
    ANIMATION_ENDPOINT, ENDPOINT, PROMPT, SIDE, VIDEO_ENDPOINT, animation, animations, fal,
    fal_from, file_at, picture, start_from, still_and_animation, uploaded_to, uploads, video,
};
use common::film::Film;
use common::headless::Headless;
use common::jobs::Workspace;
use common::secrecy::{KEY, NEW_KEY, set};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, Event, Reply, Request, RunOutcome};
use studio_core::{
    BlobHash, EndpointDescriptor, EndpointId, Error, FailureKind, FrameRequest, JobHandle,
    JobPhase, JobState, MediaReader, MediaSpec, MediaWriter, NodeId, ParamValue, PixelFormat,
    Provider, ProviderError, Rational, Resolution, ResolutionChoice, RunAcceptance, RunNeed, Usd,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::{Body, Fault, Loopback, Received, Recording, Reply as Answer};

/// In the URL of what begins an upload, and of no other request.
const INITIATE: &str = "storage/upload/initiate";
/// In the URL that an upload goes to, and of no other request.
const UPLOAD: &str = "?scrubbed";
/// In the URL of a submission of an animation, and of no other request.
const ANIMATE: &str = "/lite/image-to-video";
/// In the URL of a file on fal's servers.
const FILES: &str = "fal.media";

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

/// The requests with `method` to a URL with `part` in it.
fn sent(vendor: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().contains(part);
    vendor.requests().into_iter().filter(asked).collect()
}

/// What the only submission of an animation starts from.
fn animated_from(vendor: &Loopback) -> String {
    let [submission] = &sent(vendor, "POST", ANIMATE)[..] else {
        panic!("expected one submission");
    };
    let input: serde_json::Value = serde_json::from_slice(&submission.body).unwrap();
    input["image_url"].as_str().unwrap().to_owned()
}

/// The last file fetched in `recording`.
fn file_of(recording: &Recording) -> Vec<u8> {
    let mut files = recording.exchanges.iter().rev();
    let file = files.find(|e| e.request.method == "GET" && e.request.url.contains(FILES));
    file.and_then(|file| file.response.body.as_ref())
        .unwrap()
        .bytes()
}

fn whole_seconds(seconds: i64) -> (&'static str, ParamValue) {
    ("duration", ParamValue::Rational(Rational::whole(seconds)))
}

fn at(short_side: u32) -> (&'static str, ParamValue) {
    let resolution = Resolution::new(short_side).unwrap();
    let chosen = ResolutionChoice::Named(resolution);
    ("resolution", ParamValue::Resolution(chosen))
}

/// Has a video of four seconds start from the picture `image` gives, as the
/// Output Node.
fn animate(film: &mut Film<'_>, prompt: NodeId, image: (NodeId, &str)) -> NodeId {
    let video = film.add("image_to_video", [whole_seconds(4), at(720)]);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect(image, (video, "first_image"));
    film.pin(video, ANIMATION_ENDPOINT);
    film.set_output(video);
    video
}

/// Waits until a Job of the Run fetches what it made.
fn wait_until_saving(film: &mut Film<'_>) {
    loop {
        if let Event::NodeProgress { phase, .. } = film.studio.next_event()
            && phase == Some(JobPhase::Saving)
        {
            return;
        }
    }
}

fn text() -> (&'static str, ParamValue) {
    ("text", ParamValue::Text(PROMPT.to_owned()))
}

/// Prompt, Text to image and Image to video, with nothing uploaded: fal has
/// the still already. The project is at 30 frames a second, and the Take
/// keeps the 24 of the Endpoint.
fn a_prompt_becomes_a_still_and_the_still_a_video(
    studio: &mut dyn Studio,
    bundles: &Path,
    vendor: &Loopback,
) {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 30, (SIDE, SIDE));
    let prompt = film.add("prompt", [text()]);
    let still = film.add("text_to_image", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.pin(still, ENDPOINT);
    let video = animate(&mut film, prompt, (still, "image"));

    film.start(None).unwrap();
    let (outcome, phases) = film.finish();

    assert_eq!(outcome, RunOutcome::Succeeded);
    let of = |node| {
        phases
            .iter()
            .filter(move |(of, _)| *of == node)
            .map(|(_, phase)| *phase)
    };
    let usual = [JobPhase::Queued, JobPhase::Running, JobPhase::Saving];
    assert_eq!(of(still).collect::<Vec<_>>(), usual);
    assert_eq!(of(video).collect::<Vec<_>>(), usual, "nothing is uploaded");
    let [(spec, content)] = &film.assets()[..] else {
        panic!("expected the Output Node's video alone");
    };
    let file = file_of(&still_and_animation()[1]);
    assert_eq!(*content, BlobHash::of(&file), "byte for byte");
    let MediaSpec::Video(spec) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!(spec.frame_rate, Rational::whole(24));
    let jobs = film.jobs();
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.state == JobState::Succeeded));
    // Four seconds at $0.03.
    let filmed = jobs.iter().find(|job| job.ran_on.0 == ANIMATION_ENDPOINT);
    assert_eq!(filmed.unwrap().est_cost.usd, Usd::from_cents(12));
    assert!(sent(vendor, "POST", INITIATE).is_empty());
    assert!(sent(vendor, "PUT", "").is_empty());
    let still_at = sent(vendor, "GET", FILES)[0].url.to_string();
    assert_eq!(animated_from(vendor), still_at);

    let before = vendor.requests().len();
    assert_eq!(film.run(), RunOutcome::Succeeded);

    assert_eq!(film.takes(), 1, "it is the same Take");
    assert_eq!(vendor.requests().len(), before, "fal heard nothing");
}

#[test]
fn a_prompt_becomes_a_still_and_the_still_a_video_in_process() {
    let vendor = Loopback::replay(still_and_animation());
    in_process(vendor, a_prompt_becomes_a_still_and_the_still_a_video);
}

#[test]
fn a_prompt_becomes_a_still_and_the_still_a_video_over_json_rpc() {
    let vendor = Loopback::replay(still_and_animation());
    over_json_rpc(vendor, a_prompt_becomes_a_still_and_the_still_a_video);
}

/// The Text to video Node of M1, pinned to an Endpoint of fal's.
#[test]
fn text_becomes_a_video() {
    let vendor = Loopback::replay([Recording::load("fal/video_made")]);
    in_process(vendor, |studio, bundles, vendor| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1920, 1080));
        let prompt = film.add("prompt", [text()]);
        let video = film.add("text_to_video", [whole_seconds(1), at(480)]);
        film.connect((prompt, "text"), (video, "prompt"));
        film.pin(video, VIDEO_ENDPOINT);
        film.set_output(video);

        assert_eq!(film.run(), RunOutcome::Succeeded);

        assert_eq!(film.takes(), 1);
        assert_eq!(film.jobs()[0].est_cost.usd, Usd::from_cents(2));
        assert_eq!(film.jobs()[0].actual_cost_usd, None, "fal doesn't say");
        assert_eq!(film.run(), RunOutcome::Succeeded);
        assert_eq!(sent(vendor, "POST", "").len(), 1);
    });
}

/// The picture is the user's own. It goes nowhere before they have agreed,
/// knowing what becomes of it, and its link stays out of the project.
fn an_imported_picture_is_uploaded_once_the_user_agrees(
    studio: &mut dyn Studio,
    bundles: &Path,
    vendor: &Loopback,
) {
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let mut film = Film::new(studio, bundles, 24, (1920, 1080));
    let asset = film.import(&picture());
    let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
    let prompt = film.add("prompt", [text()]);
    let video = animate(&mut film, prompt, (source, "media"));

    let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
        panic!("expected to be asked");
    };

    let [RunNeed::MediaConsent { endpoint, terms }] = &needs[..] else {
        panic!("expected to be asked for the picture, got {needs:?}");
    };
    assert_eq!(*endpoint, EndpointId(ANIMATION_ENDPOINT.to_owned()));
    let terms = terms.as_deref().unwrap_or_default();
    for said in ["24 hours", "anyone", "90 days", "7 days"] {
        assert!(terms.contains(said), "{said} in {terms}");
    }
    assert!(vendor.requests().is_empty());

    let accepted = RunAcceptance {
        items: needs.clone(),
        ..RunAcceptance::default()
    };
    film.start(Some(accepted)).unwrap();
    let (outcome, phases) = film.finish();

    assert_eq!(outcome, RunOutcome::Succeeded);
    let phases: Vec<_> = phases.iter().filter(|(of, _)| *of == video).collect();
    assert_eq!(*phases[0], (video, JobPhase::Uploading), "{phases:?}");
    let [upload] = &sent(vendor, "PUT", UPLOAD)[..] else {
        panic!("expected one upload");
    };
    assert_eq!(upload.body, std::fs::read(picture()).unwrap());
    let link = animated_from(vendor);
    let files = files_under(bundles);
    assert!(!files.is_empty());
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        let mut windows = bytes.windows(link.len());
        assert!(
            !windows.any(|w| w == link.as_bytes()),
            "in {}",
            file.display()
        );
    }
}

#[test]
fn an_imported_picture_is_uploaded_once_the_user_agrees_in_process() {
    let vendor = Loopback::replay(animations());
    in_process(vendor, an_imported_picture_is_uploaded_once_the_user_agrees);
}

#[test]
fn an_imported_picture_is_uploaded_once_the_user_agrees_over_json_rpc() {
    let vendor = Loopback::replay(animations());
    over_json_rpc(vendor, an_imported_picture_is_uploaded_once_the_user_agrees);
}

/// fal says to come back in a second. The Run shows that it waits, and then
/// goes on.
#[test]
fn a_submission_turned_away_waits_for_its_turn() {
    let vendor = Loopback::replay(still_and_animation());
    vendor.script(ANIMATE, [Fault::busy(1)]);
    in_process(vendor, |studio, bundles, vendor| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (SIDE, SIDE));
        let prompt = film.add("prompt", [text()]);
        let still = film.add("text_to_image", []);
        film.connect((prompt, "text"), (still, "prompt"));
        film.pin(still, ENDPOINT);
        let video = animate(&mut film, prompt, (still, "image"));
        let since = Instant::now();

        film.start(None).unwrap();
        let (outcome, phases) = film.finish();

        assert_eq!(outcome, RunOutcome::Succeeded);
        assert!(since.elapsed() >= Duration::from_secs(1));
        assert!(
            phases.contains(&(video, JobPhase::WaitingForSlot)),
            "{phases:?}"
        );
        assert_eq!(sent(vendor, "POST", ANIMATE).len(), 2);
        assert_eq!(film.jobs().len(), 2);
    });
}

/// The Job is paid for, so its video is fetched all the same.
#[test]
fn a_run_cancelled_while_its_video_comes_ends_at_once_and_wastes_nothing() {
    let vendor = Loopback::replay([Recording::load("fal/video_made")]);
    let pause = Duration::from_secs(6);
    vendor.script(FILES, [Fault::Pause(100, pause)]);
    in_process(vendor, |studio, bundles, vendor| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1920, 1080));
        let prompt = film.add("prompt", [text()]);
        let video = film.add("text_to_video", [whole_seconds(1), at(480)]);
        film.connect((prompt, "text"), (video, "prompt"));
        film.pin(video, VIDEO_ENDPOINT);
        film.set_output(video);
        let run = film.start(None).unwrap();
        wait_until_saving(&mut film);
        let since = Instant::now();

        let project = film.project;
        film.send(Command::CancelRun { project, run });
        assert_eq!(film.finish().0, RunOutcome::Cancelled);

        assert!(since.elapsed() < Duration::from_secs(5));
        while film.jobs()[0].state != JobState::Succeeded {
            assert!(since.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(film.run(), RunOutcome::Succeeded);
        assert_eq!(film.takes(), 1);
        assert_eq!(sent(vendor, "POST", "").len(), 1);
    });
}

/// The next time the project is opened, the video is fetched from the start.
#[test]
fn closing_the_project_does_not_wait_for_a_video_to_come() {
    let vendor = Loopback::replay([Recording::load("fal/video_made")]);
    vendor.script(FILES, [Fault::Pause(100, Duration::from_secs(20))]);
    in_process(vendor, |studio, bundles, _| {
        studio.request(Request::new(set("fal", KEY))).unwrap();
        let mut film = Film::new(studio, bundles, 24, (1920, 1080));
        let prompt = film.add("prompt", [text()]);
        let video = film.add("text_to_video", [whole_seconds(1), at(480)]);
        film.connect((prompt, "text"), (video, "prompt"));
        film.pin(video, VIDEO_ENDPOINT);
        film.set_output(video);
        film.start(None).unwrap();
        wait_until_saving(&mut film);
        let since = Instant::now();

        let project = film.project;
        let closed = film.send(Command::CloseProject { project });

        assert!(matches!(closed, Reply::Closed { .. }), "{closed:?}");
        assert!(since.elapsed() < Duration::from_secs(10));
    });
}

fn endpoint(provider: &dyn Provider) -> EndpointDescriptor {
    let mut endpoints = provider.endpoints().into_iter();
    endpoints.find(|e| e.id.0 == ANIMATION_ENDPOINT).unwrap()
}

/// Submits an animation of [`picture`].
async fn submit(provider: &dyn Provider) -> Result<JobHandle, ProviderError> {
    submit_in(provider, &Workspace::with_inputs(&[&picture()])).await
}

async fn submit_in(
    provider: &dyn Provider,
    workspace: &Workspace,
) -> Result<JobHandle, ProviderError> {
    let request = animation(&picture(), PROMPT, 0);
    let endpoint = endpoint(provider);
    provider
        .submit(&endpoint, &request, &workspace.workspace)
        .await
}

/// An adapter that remembers links in `file`, for a user with `key`.
fn remembering(vendor: &Loopback, file: &Path, key: &'static str) -> Arc<dyn Provider> {
    let config = ProvidersConfig {
        loopback_port: Some(vendor.port()),
        fal_links_file: Some(file.to_owned()),
        ..ProvidersConfig::default()
    };
    fal_from(&config, Some(key))
}

#[tokio::test]
async fn a_picture_is_uploaded_once_and_only_fal_gets_the_key() {
    let vendor = Loopback::replay(animations());
    let provider = fal(vendor.port());

    for _ in 0..3 {
        submit(&*provider).await.unwrap();
    }

    let initiated = sent(&vendor, "POST", INITIATE);
    assert_eq!(initiated.len(), 1);
    let lifecycle = initiated[0].header("x-fal-object-lifecycle-preference");
    assert_eq!(lifecycle, Some(r#"{"expiration_duration_seconds":86400}"#));
    assert_eq!(sent(&vendor, "PUT", UPLOAD).len(), 1);
    assert_eq!(sent(&vendor, "POST", ANIMATE).len(), 3);
    // Each time it is used again, it is first tried.
    let tried = sent(&vendor, "GET", FILES);
    assert_eq!(tried.len(), 2);
    assert!(tried.iter().all(|r| r.header("range") == Some("bytes=0-0")));
    for request in vendor.requests() {
        let host = request.url.host_str().unwrap();
        let fals = ["queue.fal.run", "rest.fal.ai"].contains(&host);
        assert_eq!(request.key_header().is_some(), fals, "{request:?}");
    }
}

#[tokio::test]
async fn jobs_that_need_the_same_picture_at_once_upload_it_once() {
    let vendor = Loopback::replay(animations());
    vendor.script(UPLOAD, [Fault::Delay(Duration::from_millis(300))]);
    let provider = fal(vendor.port());

    let (one, two) = tokio::join!(submit(&*provider), submit(&*provider));

    one.unwrap();
    two.unwrap();
    assert_eq!(sent(&vendor, "PUT", UPLOAD).len(), 1);
    assert_eq!(sent(&vendor, "POST", ANIMATE).len(), 2);
}

#[tokio::test]
async fn an_upload_is_used_again_by_the_next_engine_but_never_with_another_key() {
    let vendor = Loopback::replay(animations());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("links.json");
    let uploads = || sent(&vendor, "PUT", UPLOAD).len();

    submit(&*remembering(&vendor, &file, KEY)).await.unwrap();
    submit(&*remembering(&vendor, &file, KEY)).await.unwrap();
    assert_eq!(uploads(), 1);

    submit(&*remembering(&vendor, &file, NEW_KEY))
        .await
        .unwrap();
    assert_eq!(uploads(), 2, "it may be another account");
    submit(&*remembering(&vendor, &file, KEY)).await.unwrap();
    assert_eq!(uploads(), 2);
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(!kept.contains(KEY) && !kept.contains(NEW_KEY));
}

/// A link that leads nowhere is replaced before the Job is submitted, so
/// there is one submission, and one Job to pay for.
#[tokio::test]
async fn a_dead_link_is_replaced_before_the_job_is_submitted() {
    let vendor = Loopback::replay(animations());
    let provider = fal(vendor.port());
    submit(&*provider).await.unwrap();
    vendor.script(FILES, [Fault::status(404, [])]);

    submit(&*provider).await.unwrap();

    assert_eq!(sent(&vendor, "PUT", UPLOAD).len(), 2);
    assert_eq!(sent(&vendor, "POST", ANIMATE).len(), 2, "one for each Job");
}

/// Nobody has a Job yet, so all of these can safely be tried again; and
/// nobody reads a link in any of them.
#[tokio::test]
async fn an_upload_that_fails_submits_nothing_and_says_why_without_the_link() {
    let quoting = |status| {
        let detail = format!("no access to https://v3b.fal.media/files/b/secret for {KEY}");
        Fault::Answer(Answer {
            status,
            headers: Default::default(),
            body: Some(Body::Json(serde_json::json!({ "detail": detail }))),
        })
    };
    let insecure = Fault::Answer(Answer {
        status: 200,
        headers: Default::default(),
        body: Some(Body::Json(serde_json::json!({
            "upload_url": "http://v3b.fal.media/secret", "file_url": "http://v3b.fal.media/secret",
        }))),
    });
    let gone = Some(FailureKind::Unavailable);
    for (part, faults, kind) in [
        (INITIATE, vec![quoting(401)], Some(FailureKind::BadKey)),
        (INITIATE, vec![quoting(403)], Some(FailureKind::NoCredit)),
        (
            INITIATE,
            vec![Fault::busy(3600)],
            Some(FailureKind::Overloaded),
        ),
        (INITIATE, vec![quoting(500)], gone),
        (INITIATE, vec![Fault::Drop], gone),
        (INITIATE, vec![insecure], None),
        (UPLOAD, vec![quoting(403)], None),
        (UPLOAD, vec![Fault::Drop; 3], gone),
    ] {
        let vendor = Loopback::replay(animations());
        vendor.script(part, faults.clone());
        let workspace = Workspace::with_inputs(&[&picture()]);

        let failed = submit_in(&*fal(vendor.port()), &workspace).await;

        let Err(ProviderError::Failed(failure)) = failed else {
            panic!("expected a failure for {:?}, got {failed:?}", faults[0]);
        };
        assert_eq!(failure.kind, kind, "{failure}");
        for secret in ["secret", "scrubbed", "https://", KEY] {
            assert!(!format!("{failure:?}").contains(secret), "{failure}");
        }
        assert!(sent(&vendor, "POST", ANIMATE).is_empty());
        let busy = kind == Some(FailureKind::Overloaded);
        let asked = busy.then_some(Duration::from_secs(3600));
        assert_eq!(workspace.reported.waits(), Vec::from_iter(asked));
    }
}

#[tokio::test]
async fn a_job_given_up_while_its_picture_is_uploaded_is_never_submitted() {
    let vendor = Loopback::replay(animations());
    vendor.script(UPLOAD, [Fault::Delay(Duration::from_secs(20))]);
    let provider = fal(vendor.port());
    let workspace = Workspace::with_inputs(&[&picture()]);
    let since = Instant::now();

    let (submitted, ()) = tokio::join!(submit_in(&*provider, &workspace), async {
        while sent(&vendor, "PUT", UPLOAD).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        workspace.workspace.cancel.cancel();
    });

    assert_eq!(submitted, Err(ProviderError::Cancelled));
    assert!(since.elapsed() < Duration::from_secs(10));
    assert!(sent(&vendor, "POST", ANIMATE).is_empty());
}

/// Its Endpoint says so before anything of the user's leaves the machine.
#[tokio::test]
async fn a_picture_the_model_does_not_take_is_not_uploaded() {
    let vendor = Loopback::replay([]);
    let provider = fal(vendor.port());
    let dir = tempfile::tempdir().unwrap();
    let large = dir.path().join("large.png");
    let mut bytes = std::fs::read(picture()).unwrap();
    bytes.resize(8_000_001, 0);
    std::fs::write(&large, bytes).unwrap();
    let workspace = Workspace::with_inputs(&[&large]);
    let request = animation(&large, PROMPT, 0);
    let endpoint = endpoint(&*provider);

    let refused = provider.submit(&endpoint, &request, &workspace.workspace);
    let refused = refused.await.unwrap_err();

    assert_eq!(refused.kind(), Some(FailureKind::InvalidRequest));
    assert!(refused.to_string().contains("8000000 at most"), "{refused}");
    assert!(vendor.requests().is_empty());
}

/// fal is sent a PNG of what a screen shows of it.
#[tokio::test]
async fn a_picture_of_a_kind_that_no_model_takes_is_uploaded_as_a_png() {
    let bright =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/bright.hdr");
    let dir = tempfile::tempdir().unwrap();
    let shown = dir.path().join("shown.png");
    let request = FrameRequest::new(PixelFormat::Rgb8);
    let mut picture = Reader::new(Decoding::Software)
        .open(&bright, request)
        .unwrap();
    let frame = picture.next_frame().unwrap().unwrap();
    Writer::new().write_still(&shown, &frame).unwrap();
    let (taken, links) = uploads(&[std::fs::read(&shown).unwrap()]);
    let [mut first, mut more] = animations().try_into().unwrap();
    first.exchanges.drain(..2); // The upload of another picture.
    for animated in [&mut first, &mut more] {
        start_from(animated, &links[0]);
    }
    let vendor = Loopback::replay([taken, first, more]);
    let provider = fal(vendor.port());
    let workspace = Workspace::with_inputs(&[&bright]);
    let request = animation(&bright, PROMPT, 0);
    let endpoint = endpoint(&*provider);

    for _ in 0..2 {
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        submitted.await.unwrap();
    }

    let [upload] = &sent(&vendor, "PUT", UPLOAD)[..] else {
        panic!("expected one upload");
    };
    assert_eq!(upload.header("content-type"), Some("image/png"));
    assert!(workspace.is_empty(), "the copy is gone");
}

/// Whatever fal says of a request, its words may hold the link it was given.
#[tokio::test]
async fn a_link_that_fal_quotes_is_not_passed_on() {
    let mut recordings = animations();
    let link = uploaded_to(&recordings[0]);
    let quoted = format!("Could not read {link}");
    for exchange in &mut recordings[0].exchanges {
        let url = &exchange.request.url;
        if exchange.request.method == "GET"
            && url.contains("queue.fal.run")
            && !url.ends_with("/status")
        {
            exchange.response.status = 422;
            exchange.response.body = Some(Body::Json(serde_json::json!({ "detail": [{
                "loc": ["body", "image_url"], "msg": quoted, "type": "file_download_error",
            }] })));
        }
    }
    let vendor = Loopback::replay(recordings);
    let provider = fal(vendor.port());
    let workspace = Workspace::with_inputs(&[&picture()]);

    let failure = common::jobs::failure(
        &*provider,
        &endpoint(&*provider),
        &animation(&picture(), PROMPT, 0),
        &workspace,
    )
    .await;

    assert_eq!(failure.kind, Some(FailureKind::InvalidRequest));
    assert!(
        failure.reason.contains("Could not read [link]"),
        "{failure}"
    );
}

/// A limit over fal's own only makes Jobs wait there instead of here.
#[tokio::test]
async fn a_poll_told_to_wait_says_for_how_long() {
    let vendor = Loopback::replay([Recording::load("fal/video_made")]);
    let provider = fal(vendor.port());
    let mut endpoints = provider.endpoints().into_iter();
    let endpoint = endpoints.find(|e| e.id.0 == VIDEO_ENDPOINT).unwrap();
    let workspace = Workspace::new();
    let job = provider
        .submit(&endpoint, &video(PROMPT), &workspace.workspace)
        .await
        .unwrap();
    vendor.script("/status", [Fault::busy(7)]);

    let polled = provider.poll(&job, &workspace.workspace).await;

    assert_eq!(polled.unwrap_err().kind(), Some(FailureKind::Overloaded));
    assert_eq!(workspace.reported.waits(), [Duration::from_secs(7)]);
    assert_eq!(provider.jobs_at_once(), Some(2));
}

/// The still was made by another engine a while ago; its link is remembered
/// from when the still was fetched, under the key it was fetched with.
#[tokio::test]
async fn a_still_of_fals_is_animated_by_its_own_link_while_that_is_young() {
    use common::jobs::submit_and_finish;

    let mut recordings = still_and_animation();
    let made = file_of(&recordings[0]);
    let dir = tempfile::tempdir().unwrap();
    let still_file = dir.path().join("still.png");
    std::fs::write(&still_file, &made).unwrap();
    // What the old still's successor is uploaded as.
    let uploaded = uploaded_to(&recordings[1]);
    let mut after_upload = recordings[1].clone();
    start_from(&mut after_upload, &uploaded);
    for exchange in &mut after_upload.exchanges {
        if exchange.request.method == "PUT" && exchange.request.url.contains(UPLOAD) {
            exchange.request.body = Body::of(&made);
        }
    }
    after_upload.exchanges.push(file_at(&uploaded, &made));
    recordings.push(after_upload);
    let vendor = Loopback::replay(recordings);
    let file = dir.path().join("links.json");
    let still = common::fal::still(PROMPT, 0);
    let provider = remembering(&vendor, &file, KEY);
    let mut endpoints = provider.endpoints().into_iter();
    let stills = endpoints.find(|e| e.id.0 == ENDPOINT).unwrap();
    submit_and_finish(&*provider, &stills, &still, &Workspace::new()).await;
    let animate = async |key| {
        let provider = remembering(&vendor, &file, key);
        let request = animation(&still_file, PROMPT, 0);
        let workspace = Workspace::with_inputs(&[&still_file]);
        let endpoint = endpoint(&*provider);
        let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
        submitted.await.unwrap();
        sent(&vendor, "PUT", UPLOAD).len()
    };

    assert_eq!(animate(KEY).await, 0);
    assert_eq!(animate(NEW_KEY).await, 1);
    let kept = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, kept.replace("\"until\":", "\"until\":0,\"was\":")).unwrap();
    assert_eq!(animate(KEY).await, 2, "its time is up");
}
