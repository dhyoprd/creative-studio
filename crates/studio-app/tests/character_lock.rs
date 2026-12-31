//! Ticket #197: the Characters of a Node reach an Endpoint that takes them,
//! or the graph doesn't compile, in process and over JSON-RPC.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::headless::Headless;
use common::jobs::decode;
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    BlobHash, CHARACTERS_PARAM, CharacterId, CharacterReference, CompileError, CompileWarning,
    DagNode, Error, FailureKind, LimitUnmet, MediaKind, NodeId, ParamValue, PixelFormat, Rejection,
    RejectionReason,
};
use studio_ml::test_provider::{
    CHARACTER_VIEWS_ENDPOINT, CHARACTERS_ENDPOINT, InputStamp, TEXT_TO_IMAGE_ENDPOINT, only_on,
    read_input_stamp, refuse_marker,
};

const FLAG: &str = "--test-provider-steered";

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.steered = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &[FLAG]);
    check(&mut engine.client(), &engine.bundles());
}

fn photos() -> [PathBuf; 3] {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
    [
        fixtures.join("lighthouse.png"),
        media.join("quadrants.png"),
        media.join("quadrants.jpg"),
    ]
}

/// A Character whose references are the files `shown`, in order.
fn cast(film: &mut Film, name: &str, shown: &[&PathBuf]) -> CharacterId {
    let character = film.create_character(name);
    let references = shown.iter().map(|file| CharacterReference {
        asset: film.import(file),
        crop: None,
    });
    let references = references.collect();
    let project = film.project;
    film.send(Command::SetCharacterReferences {
        project,
        character,
        references,
    });
    character
}

/// A still from `prompt` that shows `characters`.
fn still_of(film: &mut Film, prompt: &str, characters: &[CharacterId]) -> NodeId {
    let text = ParamValue::Text(prompt.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let characters = ParamValue::Characters(characters.to_vec());
    let still = film.add("text_to_image", [(CHARACTERS_PARAM, characters)]);
    film.connect((prompt, "text"), (still, "prompt"));
    film.set_output(still);
    still
}

fn compiled(film: &mut Film, node: NodeId) -> Result<DagNode, Vec<CompileError>> {
    let (project, shot) = (film.project, film.shot);
    let compile = Request::new(Command::Compile { project, shot });
    match film.studio.request(compile) {
        Ok(Reply::Compiled { dag, .. }) => {
            Ok(dag.nodes.into_iter().find(|n| n.id == node).unwrap())
        }
        Err(Error::GraphInvalid { errors, .. }) => Err(errors),
        other => panic!("expected a DAG or its problems, got {other:?}"),
    }
}

/// What the newest still in the project says it was shown.
fn stamp(film: &mut Film, bundles: &Path) -> Option<InputStamp> {
    let media = film.media();
    let (_, newest) = media
        .iter()
        .rfind(|(kind, _)| *kind == MediaKind::Image)
        .unwrap();
    let file = blob(&bundles.join("Lighthouse.studio"), &newest.to_hex());
    let (_, frames) = decode(&file, PixelFormat::Rgb8);
    read_input_stamp(&frames[0])
}

/// A still of two Characters: only the Endpoint that takes both is left, it
/// gets their images in order, and what changes for one Node changes nothing
/// for others.
fn two_characters_reach_the_endpoint(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let files = photos();
    let [a, b, c] = files.each_ref();
    let hashes = files
        .each_ref()
        .map(|file| BlobHash::of(&std::fs::read(file).unwrap()));
    let ana = cast(film, "Ana", &[a, b, c]);
    let rex = cast(film, "Rex", &[c, a]);
    let of_two = still_of(film, "Ana walks Rex", &[ana, rex]);

    let node = compiled(film, of_two).unwrap();
    assert_eq!(node.endpoint.unwrap().id.0, CHARACTERS_ENDPOINT);
    let refused = |id: &str| {
        let mut rejected = node.rejected.iter();
        rejected
            .find(|r| r.endpoint.0 == id)
            .map(|r| r.reason.clone())
    };
    let too_many = |most| {
        let unmet = LimitUnmet::Characters { asked: 2, most };
        Some(RejectionReason::LimitUnmet { unmet })
    };
    assert_eq!(refused(TEXT_TO_IMAGE_ENDPOINT), too_many(0));
    assert_eq!(refused(CHARACTER_VIEWS_ENDPOINT), too_many(1));
    // It takes four images in all: Ana's third doesn't go.
    let sent: Vec<_> = node
        .characters
        .iter()
        .map(|c| (c.name.as_str(), c.sent.len(), c.left_out.len()))
        .collect();
    assert_eq!(sent, [("Ana", 2, 1), ("Rex", 2, 0)]);
    let short = CompileWarning::ReferencesLeftOut {
        character: ana,
        name: "Ana".to_owned(),
        sent: 2,
        left_out: 1,
    };
    assert!(node.warnings.contains(&short), "{:?}", node.warnings);

    assert_eq!(film.run(), RunOutcome::Succeeded);
    let [first, second, third] = hashes;
    let of = |ana| {
        let shown: [(&str, &[BlobHash]); 2] = [(ana, &[first, second]), ("Rex", &[third, first])];
        Some(InputStamp::shown(None, &shown))
    };
    assert_eq!(stamp(film, bundles), of("Ana"));
    let jobs = film.jobs().len();
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), jobs, "nothing changed");

    // Somebody else's name is nothing to it, and Ana's is.
    let bo = cast(film, "Bo", &[b]);
    for (character, name, runs_again) in [(bo, "Bob", false), (ana, "Anna", true)] {
        let (project, name) = (film.project, name.to_owned());
        film.send(Command::RenameCharacter {
            project,
            character,
            name,
        });
        assert_eq!(film.run(), RunOutcome::Succeeded);
        assert_eq!(film.jobs().len() > jobs, runs_again);
    }
    assert_eq!(stamp(film, bundles), of("Anna"));
}

#[test]
fn two_characters_reach_the_endpoint_in_process() {
    in_process(two_characters_reach_the_endpoint);
}

#[test]
fn two_characters_reach_the_endpoint_over_json_rpc() {
    over_json_rpc(two_characters_reach_the_endpoint);
}

/// Nothing drops a Character: not a pin, and not a deletion.
fn a_lock_is_never_silently_dropped(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let [a, b, _] = &photos();
    let ana = cast(film, "Ana", &[a, b]);
    let still = still_of(film, "Ana waits", &[ana]);
    film.pin(still, TEXT_TO_IMAGE_ENDPOINT);
    let [CompileError::LimitUnmet { node, unmet, .. }] = &compiled(film, still).unwrap_err()[..]
    else {
        panic!("expected one limit");
    };
    assert_eq!(
        (*node, unmet),
        (still, &LimitUnmet::Characters { asked: 1, most: 0 })
    );

    // One that makes nothing without a Character says so.
    let (project, shot) = (film.project, film.shot);
    film.pin(still, CHARACTER_VIEWS_ENDPOINT);
    assert!(compiled(film, still).is_ok());
    let set = |characters| Command::SetParam {
        project,
        shot,
        node: still,
        name: CHARACTERS_PARAM.to_owned(),
        value: Some(ParamValue::Characters(characters)),
    };
    film.send(set(vec![]));
    let [CompileError::LimitUnmet { unmet, .. }] = &compiled(film, still).unwrap_err()[..] else {
        panic!("expected one limit");
    };
    assert_eq!(unmet, &LimitUnmet::CharacterNeeded);
    film.send(set(vec![ana]));

    let node = still;
    let clear = Command::SetCharacterReferences {
        project,
        character: ana,
        references: vec![],
    };
    film.send(clear);
    let bare = CompileError::CharacterWithoutReferences {
        node,
        character: ana,
        name: "Ana".to_owned(),
    };
    assert_eq!(compiled(film, still), Err(vec![bare]));
    let character = ana;
    film.send(Command::DeleteCharacter { project, character });
    let deleted = CompileError::UnknownCharacter { node, character };
    assert_eq!(compiled(film, still), Err(vec![deleted]));
    film.send(Command::Undo { project });
    film.send(Command::Undo { project });
    assert!(compiled(film, still).is_ok());
}

#[test]
fn a_lock_is_never_silently_dropped_in_process() {
    in_process(a_lock_is_never_silently_dropped);
}

#[test]
fn a_lock_is_never_silently_dropped_over_json_rpc() {
    over_json_rpc(a_lock_is_never_silently_dropped);
}

/// Where the Endpoint chosen is down, the Job goes to one that takes the
/// Character too, though fewer images of it, and what ran says so.
fn a_fallback_keeps_the_character(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let files = photos();
    let [a, b, c] = files.each_ref();
    let ana = cast(film, "Ana", &[a, b, c]);
    let refuse = refuse_marker(FailureKind::Unavailable);
    let away = only_on(CHARACTERS_ENDPOINT, &refuse);
    let still = still_of(film, &format!("Ana waits {away}"), &[ana]);
    let chosen = compiled(film, still).unwrap();
    assert_eq!(chosen.characters[0].sent.len(), 3);

    assert_eq!(film.run(), RunOutcome::Succeeded);

    let ran = film.jobs().into_iter().find_map(|job| job.fallback);
    let ran = ran.expect("the Job fell back");
    assert_eq!(ran.ran_on.0, CHARACTER_VIEWS_ENDPOINT);
    assert_eq!(ran.references, Some(vec![2]));
    let sent = [a, b].map(|file| BlobHash::of(&std::fs::read(file).unwrap()));
    let shown = InputStamp::shown(None, &[("Ana", &sent)]);
    assert_eq!(stamp(film, bundles), Some(shown));

    // With that one down too there is nowhere to go.
    let views = only_on(CHARACTER_VIEWS_ENDPOINT, &refuse);
    let mut film = Film {
        shot: another_shot(film),
        project: film.project,
        studio: &mut *film.studio,
    };
    still_of(&mut film, &format!("Ana leaves {away}{views}"), &[ana]);
    let why = film.run_in_vain();
    assert!(why.contains("it doesn't take Characters"), "{why}");
}

fn another_shot(film: &mut Film) -> studio_core::ShotId {
    let created = film.send(Command::CreateShot {
        project: film.project,
        name: "Quay".to_owned(),
        scene: None,
        index: None,
    });
    match created {
        Reply::ShotCreated { shot, .. } => shot,
        other => panic!("expected ShotCreated, got {other:?}"),
    }
}

#[test]
fn a_fallback_keeps_the_character_in_process() {
    in_process(a_fallback_keeps_the_character);
}

#[test]
fn a_fallback_keeps_the_character_over_json_rpc() {
    over_json_rpc(a_fallback_keeps_the_character);
}

/// A client reads off each Endpoint what it takes, before it asks.
#[test]
fn listing_endpoints_says_what_characters_each_takes() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.steered = true);
    let (project, ..) = root.create("Pilot", "");
    let capability = studio_core::Capability::TextToImage;
    let listed = root.send(Command::ListEndpoints {
        capability,
        project: Some(project),
    });
    let Ok(Reply::Endpoints {
        endpoints,
        rejected,
        ..
    }) = listed
    else {
        panic!("expected Endpoints, got {listed:?}");
    };
    let most = |id: &str| {
        let mut endpoints = endpoints.iter();
        let found = endpoints.find(|listed| listed.id.0 == id).unwrap();
        found.limits.characters.most
    };
    assert_eq!(
        [
            TEXT_TO_IMAGE_ENDPOINT,
            CHARACTER_VIEWS_ENDPOINT,
            CHARACTERS_ENDPOINT
        ]
        .map(most),
        [0, 1, 2]
    );
    // For a Node that asks for nobody.
    let needs = Rejection {
        endpoint: studio_core::EndpointId(CHARACTER_VIEWS_ENDPOINT.to_owned()),
        reason: RejectionReason::LimitUnmet {
            unmet: LimitUnmet::CharacterNeeded,
        },
    };
    assert!(rejected.unwrap().contains(&needs));
}
