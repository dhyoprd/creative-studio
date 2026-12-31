//! Tickets #197 and #198: the Characters of a Node reach an Endpoint that
//! takes them, or the graph doesn't compile. It gets their crops, once the
//! user agrees that it may, and the Take says who is in it. In process and
//! over JSON-RPC.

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
    Crop, DagNode, Error, FailureKind, Frame, LimitUnmet, MediaKind, MediaWriter, NodeId,
    ParamValue, PixelFormat, Rejection, RejectionReason, RunAcceptance, RunNeed, TakeCharacter,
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
    let [shown] = &taken(film)[..] else {
        panic!("expected one Character");
    };
    assert_eq!((shown.node, shown.character), (still, ana));
    let first_two = chosen.characters[0].sent[..2].iter();
    let first_two: Vec<_> = first_two.map(|sent| sent.asset).collect();
    let sent: Vec<_> = shown.sent.iter().map(|sent| sent.asset).collect();
    assert_eq!(sent, first_two, "and not the third");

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

/// The Characters of the Shot's selected Take.
fn taken(film: &mut Film) -> Vec<TakeCharacter> {
    let storyboard = film.snapshot().project.storyboard;
    let shot = storyboard.shot(film.shot).unwrap();
    let selected = shot.takes.iter().find(|t| Some(t.id) == shot.selected_take);
    selected.unwrap().characters.clone()
}

fn set_references(film: &mut Film, character: CharacterId, references: &[CharacterReference]) {
    let (project, references) = (film.project, references.to_vec());
    film.send(Command::SetCharacterReferences {
        project,
        character,
        references,
    });
}

/// `crop` of the still `file`, as the engine should cut it.
fn cut(file: &Path, crop: Crop) -> BlobHash {
    let (_, frames) = decode(file, PixelFormat::Rgb8);
    let whole = &frames[0];
    let lines = whole.data.chunks_exact(whole.width as usize * 3);
    let lines = lines.skip(crop.y as usize).take(crop.height as usize);
    let (from, to) = (crop.x as usize * 3, (crop.x + crop.width) as usize * 3);
    let part = Frame {
        width: crop.width,
        height: crop.height,
        data: lines.flat_map(|line| &line[from..to]).copied().collect(),
        ..whole.clone()
    };
    let dir = tempfile::tempdir().unwrap();
    let cut = dir.path().join("cut.png");
    studio_media::Writer::new()
        .write_still(&cut, &part)
        .unwrap();
    BlobHash::of(&std::fs::read(cut).unwrap())
}

/// A photo of a person goes to a cloud Endpoint once the user agrees, cut to
/// its crop, and the Take says which images went.
fn crops_go_once_agreed_to_and_the_take_records_them(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let [photo, whole, _] = &photos();
    let crop = |x| Crop {
        x,
        y: 100,
        width: 300,
        height: 200,
    };
    let (asset, other) = (film.import(photo), film.import(whole));
    let references = |x| {
        [
            CharacterReference {
                asset,
                crop: Some(crop(x)),
            },
            CharacterReference {
                asset: other,
                crop: None,
            },
        ]
    };
    let ana = film.create_character("Ana");
    set_references(film, ana, &references(40));
    let nobody = still_of(film, "An empty quay", &[]);
    let still = still_of(film, "Ana waits", &[ana]);

    let refused = film.start(None).unwrap_err();
    let Error::AcceptanceRequired { needs, .. } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    let asked: Vec<_> = needs
        .iter()
        .map(|need| match need {
            RunNeed::MediaConsent { endpoint, .. } => endpoint.0.as_str(),
            other => panic!("expected consent, got {other:?}"),
        })
        .collect();
    assert_eq!(asked, [CHARACTERS_ENDPOINT], "and not for the empty quay");
    assert!(film.jobs().is_empty());
    let agreed = RunAcceptance {
        items: needs,
        ..RunAcceptance::default()
    };
    film.start(Some(agreed)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);

    let whole = BlobHash::of(&std::fs::read(whole).unwrap());
    let shown = |x| InputStamp::shown(None, &[("Ana", &[cut(photo, crop(x)), whole])]);
    let record = |x| TakeCharacter {
        node: still,
        character: ana,
        name: "Ana".to_owned(),
        sent: references(x).to_vec(),
    };
    assert_eq!(stamp(film, bundles), Some(shown(40)));
    assert_eq!(taken(film), [record(40)]);

    // Another crop is another still of Ana, and changes nothing of the other.
    // Nobody is asked again.
    let keys = |film: &mut Film| [nobody, still].map(|node| compiled(film, node).unwrap().key);
    let before = keys(film);
    set_references(film, ana, &references(41));
    let after = keys(film);
    assert_eq!(before[0], after[0]);
    assert_ne!(before[1], after[1]);
    let jobs = film.jobs().len();
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), jobs + 1);
    assert_eq!(stamp(film, bundles), Some(shown(41)));
    assert_eq!(taken(film), [record(41)]);
    assert_eq!(film.takes(), 2);

    // What comes from the cache was made with somebody too. This one looks
    // the same, but is another Character.
    let project = film.project;
    film.send(Command::DeleteCharacter {
        project,
        character: ana,
    });
    let again = film.create_character("Ana");
    set_references(film, again, &references(41));
    let (shot, name) = (film.shot, CHARACTERS_PARAM.to_owned());
    let value = Some(ParamValue::Characters(vec![again]));
    film.send(Command::SetParam {
        project,
        shot,
        node: still,
        name,
        value,
    });
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), jobs + 1, "it is cached");
    let of_another = TakeCharacter {
        character: again,
        ..record(41)
    };
    assert_eq!(taken(film), [of_another]);
    assert_eq!(film.takes(), 3);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.takes(), 3);
}

fn in_the_cloud_in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn in_the_cloud_over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = [FLAG, "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

#[test]
fn crops_go_once_agreed_to_and_the_take_records_them_in_process() {
    in_the_cloud_in_process(crops_go_once_agreed_to_and_the_take_records_them);
}

#[test]
fn crops_go_once_agreed_to_and_the_take_records_them_over_json_rpc() {
    in_the_cloud_over_json_rpc(crops_go_once_agreed_to_and_the_take_records_them);
}

/// A Character of generated images alone is nobody's photo. One made of a
/// photo still is, at any remove. A Take names those behind every Node.
fn generated_references_ask_nothing(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let quay = still_of(film, "A quay", &[]);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let [(_, made)] = film.media()[..] else {
        panic!("expected one still");
    };
    let assets = film.snapshot().project.assets;
    let asset = assets.iter().find(|a| a.blob == made).unwrap().id;
    let bo = film.create_character("Bo");
    set_references(film, bo, &[CharacterReference { asset, crop: None }]);
    let still = still_of(film, "Bo waits", &[bo]);
    let project = film.project;
    let mute = |film: &mut Film, node, output| {
        film.send(Command::SetOutputNode {
            project,
            shot: film.shot,
            node,
            output,
        })
    };
    mute(film, quay, false);
    mute(film, still, false);

    // The Take is of the video, and Bo is in the still behind it.
    let text = ParamValue::Text("A gull lands".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let second = ParamValue::Rational(studio_core::Rational::whole(1));
    let video = film.add("image_to_video", [("duration", second)]);
    film.connect((still, "image"), (video, "first_image"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.set_output(video);

    assert_eq!(film.run(), RunOutcome::Succeeded);
    let [shown] = &taken(film)[..] else {
        panic!("expected one Character");
    };
    assert_eq!((shown.node, shown.character), (still, bo));

    // One photo among them, and the Endpoint may not have it unasked.
    let photo = film.import(&photos()[0]);
    let both = [asset, photo].map(|asset| CharacterReference { asset, crop: None });
    set_references(film, bo, &both);
    let refused = film.start(None).unwrap_err();
    let Error::AcceptanceRequired { needs, .. } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    // The video starts on a still that derives from it.
    assert_eq!(needs.len(), 2, "{needs:?}");
}

#[test]
fn generated_references_ask_nothing_in_process() {
    in_the_cloud_in_process(generated_references_ask_nothing);
}

#[test]
fn generated_references_ask_nothing_over_json_rpc() {
    in_the_cloud_over_json_rpc(generated_references_ask_nothing);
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
