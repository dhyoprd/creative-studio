//! Ticket #209: fal makes stills and video of Characters. Their references
//! are uploaded in order, cut to their crops, and the prompt begins by saying
//! which is whose. `provider_contract.rs` has what every Endpoint must do.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TestRoot;
use common::fal::{
    CHARACTERS_ENDPOINT, CHEAPER_ELEMENTS_ENDPOINT, ELEMENTS_ENDPOINT, PROMPT, REFERENCES_ENDPOINT,
    animation, fal, fetched_from, picture, pictures, read_all, recordings, showing, submit_to,
    uploads,
};
use common::film::Film;
use common::jobs::{Workspace, cut};
use common::secrecy::{KEY, set};
use common::studio::InProcess;
use serde_json::{Value, json};
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    CHARACTERS_PARAM, CharacterReference, Crop, Error, FailureKind, JobRequest, NodeId, ParamValue,
    Provider, ProviderError, Rational, Resolution, ResolutionChoice, RunAcceptance, RunNeed,
};
use studio_ml::loopback::{Body, Exchange, Fault, Loopback, Received};

/// In the URL of what begins an upload, and of no other request.
const INITIATE: &str = "storage/upload/initiate";

fn sent(vendor: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let asked =
        |request: &Received| request.method == method && request.url.as_str().contains(part);
    vendor.requests().into_iter().filter(asked).collect()
}

/// What the only submission to `endpoint` was.
fn submitted(vendor: &Loopback, endpoint: &str) -> Value {
    let [submission] = &sent(vendor, "POST", endpoint)[..] else {
        panic!("expected one submission to {endpoint}");
    };
    serde_json::from_slice(&submission.body).unwrap()
}

/// Submits an animation of [`picture`] with Ana, shown by `shown`, to Kling.
async fn submit(provider: &dyn Provider, shown: &[PathBuf]) -> Result<(), ProviderError> {
    let request = showing(animation(&picture(), PROMPT, 0), &[("Ana", shown)]);
    submit_request(provider, &request, shown).await
}

async fn submit_request(
    provider: &dyn Provider,
    request: &JobRequest,
    shown: &[PathBuf],
) -> Result<(), ProviderError> {
    let first = picture();
    let files: Vec<&Path> = std::iter::once(&first)
        .chain(shown)
        .map(PathBuf::as_path)
        .collect();
    let workspace = Workspace::with_inputs(&files);
    let endpoint = common::local::endpoint(provider, ELEMENTS_ENDPOINT);
    let submitted = provider.submit(&endpoint, request, &workspace.workspace);
    submitted.await.map(|_| ())
}

/// Nobody has a Job yet if one of several uploads fails, so it can safely be
/// tried again. What did get there isn't sent twice.
#[tokio::test]
async fn an_upload_that_fails_among_others_submits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let ana = pictures(dir.path(), 3);
    let mut all = ana.clone();
    all.insert(0, picture());
    let (uploads, links) = uploads(&read_all(&all));
    let mut recordings = recordings(["fal/picture_animated"]);
    recordings[0].exchanges.drain(..2);
    submit_to(&mut recordings, ELEMENTS_ENDPOINT, |prompt, _| {
        json!({
            "prompt": format!("@Element1 shows Ana.\n{prompt}"),
            "aspect_ratio": "16:9",
            "duration": 4,
            "resolution": "720p",
            "start_image_url": links[0],
            "elements": [{
                "frontal_image_url": links[1],
                "reference_image_urls": [links[2], links[3]],
            }],
        })
    });
    recordings.push(uploads);
    let vendor = Loopback::replay(recordings);
    let fine = || Fault::Delay(Duration::ZERO);
    vendor.script(INITIATE, [fine(), fine(), Fault::status(403, [])]);
    let provider = fal(vendor.port());

    let failed = submit(&*provider, &ana).await;

    assert!(
        matches!(failed, Err(ProviderError::Failed(_))),
        "{failed:?}"
    );
    assert!(sent(&vendor, "POST", ELEMENTS_ENDPOINT).is_empty());

    submit(&*provider, &ana).await.unwrap();

    let put: Vec<_> = sent(&vendor, "PUT", "")
        .into_iter()
        .map(|r| r.body)
        .collect();
    assert!(put == read_all(&all), "each once, in order");
}

/// Kling says how small and how narrow a picture may be. Nothing of the
/// user's leaves the machine if one of several isn't as it says, or is of a
/// kind that it can't read.
#[tokio::test]
async fn nothing_is_uploaded_if_one_picture_cannot_be() {
    let dir = tempfile::tempdir().unwrap();
    let mut ana = pictures(dir.path(), 2);
    let small =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/quadrants.png");
    let large = dir.path().join("large.png");
    let mut bytes = std::fs::read(&ana[0]).unwrap();
    bytes.resize(30_000_001, 0);
    std::fs::write(&large, bytes).unwrap();
    let vendor = Loopback::replay([]);
    let provider = fal(vendor.port());

    for (odd, why) in [(small, "300x300"), (large, "30000000 at most")] {
        ana[1] = odd;
        let refused = submit(&*provider, &ana).await.unwrap_err();

        assert_eq!(refused.kind(), Some(FailureKind::InvalidRequest));
        assert!(refused.to_string().contains(why), "{refused}");
    }
    assert!(vendor.requests().is_empty());
}

/// A user with a fal key and nothing else.
fn with_a_fal_key(vendor: &Loopback, check: impl FnOnce(&mut Film<'_>)) {
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn common::studio::Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();
    check(&mut Film::new(studio, root.bundles(), 24, (1280, 720)));
}

/// The Endpoint that `node` would run on.
fn runs_on(film: &mut Film<'_>, node: NodeId) -> String {
    let (project, shot) = (film.project, film.shot);
    let Reply::Compiled { dag, .. } = film.send(Command::Compile {
        project,
        owner: shot.into(),
    }) else {
        panic!("expected a DAG");
    };
    let node = dag.nodes.into_iter().find(|n| n.id == node).unwrap();
    node.endpoint.unwrap().id.0
}

const CROP: Crop = Crop {
    x: 400,
    y: 200,
    width: 400,
    height: 320,
};

/// Ana, shown by [`CROP`] of [`picture`] and by all of `other`, as what a Node
/// takes.
fn ana(film: &mut Film<'_>, other: &Path) -> (&'static str, ParamValue) {
    let character = film.create_character("Ana");
    let (project, crop) = (film.project, Some(CROP));
    let references = vec![
        CharacterReference {
            asset: film.import(&picture()),
            crop,
        },
        CharacterReference {
            asset: film.import(other),
            crop: None,
        },
    ];
    film.send(Command::SetCharacterReferences {
        project,
        character,
        references,
    });
    (CHARACTERS_PARAM, ParamValue::Characters(vec![character]))
}

fn seconds(count: i64) -> (&'static str, ParamValue) {
    ("duration", ParamValue::Rational(Rational::whole(count)))
}

fn at(short_side: u32) -> (&'static str, ParamValue) {
    let resolution = Resolution::new(short_side).unwrap();
    let chosen = ResolutionChoice::Named(resolution);
    ("resolution", ParamValue::Resolution(chosen))
}

/// One Character in a still and in the video that begins with it: both go to
/// Endpoints that take Characters, her references are uploaded once between
/// them, and only the crop of a photo leaves the machine.
#[test]
fn a_character_goes_from_a_still_into_the_video_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let other = pictures(dir.path(), 1).remove(0);
    let (uploads, links) = uploads(&[cut(&picture(), CROP), std::fs::read(&other).unwrap()]);
    let [mut stills, mut videos] =
        <[_; 2]>::try_from(recordings(["fal/still_made", "fal/picture_animated"])).unwrap();
    let still_at = fetched_from(&stills);
    // The recorded still is too small a picture for Kling.
    let is_still = |exchange: &&mut Exchange| exchange.request.url == still_at;
    let still = stills.exchanges.iter_mut().find(is_still).unwrap();
    still.response.body = Body::of(&std::fs::read(picture()).unwrap());
    videos.exchanges.drain(..2);
    submit_to(
        std::slice::from_mut(&mut stills),
        CHARACTERS_ENDPOINT,
        |prompt, seed| {
            json!({
                "prompt": format!("Figure 1 and Figure 2 show Ana.\n{prompt}"),
                "image_size": { "width": 3413, "height": 1920 },
                "num_images": 1,
                "max_images": 1,
                "seed": seed,
                "image_urls": links,
            })
        },
    );
    submit_to(
        std::slice::from_mut(&mut videos),
        ELEMENTS_ENDPOINT,
        |prompt, _| {
            json!({
                "prompt": format!("@Element1 shows Ana.\n{prompt}"),
                "aspect_ratio": "16:9",
                "duration": 4,
                "resolution": "720p",
                "start_image_url": still_at,
                "elements": [{
                    "frontal_image_url": links[0],
                    "reference_image_urls": [links[1]],
                }],
            })
        },
    );
    let vendor = Loopback::replay([stills, videos, uploads]);
    with_a_fal_key(&vendor, |film| {
        let ana = ana(film, &other);
        let text = ParamValue::Text(PROMPT.to_owned());
        let prompt = film.add("prompt", [("text", text)]);
        let still = film.add("text_to_image", [ana.clone()]);
        let video = film.add("image_to_video", [ana, seconds(4), at(720)]);
        film.connect((prompt, "text"), (still, "prompt"));
        film.connect((prompt, "text"), (video, "prompt"));
        film.connect((still, "image"), (video, "first_image"));
        film.set_output(video);

        assert_eq!(runs_on(film, still), CHARACTERS_ENDPOINT);
        let either = [ELEMENTS_ENDPOINT, CHEAPER_ELEMENTS_ENDPOINT];
        assert!(either.contains(&runs_on(film, video).as_str()));
        film.pin(video, ELEMENTS_ENDPOINT);

        let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
            panic!("expected to be asked");
        };
        let is_consent = |need: &RunNeed| {
            matches!(need, RunNeed::MediaConsent { terms: Some(terms), .. }
                if terms.contains("24 hours"))
        };
        assert_eq!(needs.len(), 2, "for either Endpoint: {needs:?}");
        assert!(needs.iter().all(is_consent), "{needs:?}");
        assert!(vendor.requests().is_empty());
        let accepted = RunAcceptance {
            items: needs,
            ..RunAcceptance::default()
        };
        film.start(Some(accepted)).unwrap();
        assert_eq!(film.finish().0, RunOutcome::Succeeded);
    });
    assert_eq!(sent(&vendor, "POST", INITIATE).len(), 2);
    let input = submitted(&vendor, ELEMENTS_ENDPOINT);
    assert_eq!(input["start_image_url"], still_at, "it is there already");
}

#[test]
fn text_becomes_a_video_of_a_character() {
    let dir = tempfile::tempdir().unwrap();
    let other = pictures(dir.path(), 1).remove(0);
    let vendor = Loopback::replay([]);
    with_a_fal_key(&vendor, |film| {
        let ana = ana(film, &other);
        let text = ParamValue::Text(PROMPT.to_owned());
        let prompt = film.add("prompt", [("text", text)]);
        let video = film.add("text_to_video", [ana, seconds(4), at(720)]);
        film.connect((prompt, "text"), (video, "prompt"));
        film.set_output(video);

        let takes_her = [
            ELEMENTS_ENDPOINT,
            CHEAPER_ELEMENTS_ENDPOINT,
            REFERENCES_ENDPOINT,
        ];
        let chosen = runs_on(film, video);
        assert!(takes_her.contains(&chosen.as_str()), "{chosen}");
        for endpoint in takes_her {
            film.pin(video, endpoint);
            assert_eq!(runs_on(film, video), endpoint);
        }
    });
}
