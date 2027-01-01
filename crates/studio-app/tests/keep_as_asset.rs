//! Ticket #331: what a Node made is kept as an Asset, which everything in the
//! project can use and which stays when the cache is cleared.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use common::film::Film;
use common::sounds::{fixture, in_process, over_json_rpc};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    Asset, AssetId, BlobHash, Error, MadeWith, MediaKind, NodeId, ParamValue, PortRef, PortType,
};
use studio_ml::test_provider::{IMAGE_TO_VIDEO_ENDPOINT, TEXT_TO_IMAGE_ENDPOINT};

fn lighthouse() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png")
}

fn keep(film: &Film, node: NodeId, port: &str, name: Option<&str>) -> Command {
    Command::KeepAsAsset {
        project: film.project,
        owner: film.owner,
        output: PortRef::new(node, port),
        name: name.map(str::to_owned),
    }
}

fn kept(reply: &Reply) -> AssetId {
    match reply {
        Reply::AssetKept { asset, .. } => *asset,
        other => panic!("expected AssetKept, got {other:?}"),
    }
}

fn asset(film: &mut Film, id: AssetId) -> Asset {
    film.snapshot().project.asset(id).unwrap().clone()
}

/// A still from `prompt`, and the Node that says that.
fn still(film: &mut Film, prompt: &str) -> (NodeId, NodeId) {
    let text = ParamValue::Text(prompt.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let still = film.add("text_to_image", []);
    film.connect((prompt, "text"), (still, "prompt"));
    (prompt, still)
}

/// A video that starts as `first`'s picture looks.
fn moving(film: &mut Film, prompt: NodeId, first: (NodeId, &str)) -> NodeId {
    let video = film.add("image_to_video", []);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect(first, (video, "first_image"));
    video
}

fn run(film: &mut Film) {
    assert_eq!(film.run(), RunOutcome::Succeeded);
}

fn endpoints(asset: &Asset) -> BTreeSet<&str> {
    let made_with = asset.made_with.iter().map(|made_with| match made_with {
        MadeWith::Endpoint { endpoint, .. } => endpoint.0.as_str(),
        MadeWith::Unrecorded => "unrecorded",
    });
    made_with.collect()
}

/// A still on the way to a video is kept, and begins another video.
fn a_still_on_the_way_is_kept(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let (prompt, still) = still(film, "A lighthouse");
    let video = moving(film, prompt, (still, "image"));
    film.set_output(video);
    run(film);
    assert_eq!(film.media().len(), 1, "the Take's video alone");
    let bundle = bundles.join("Lighthouse.studio");
    let blobs = files_under(&bundle.join("blobs"));

    let keep_it = keep(film, still, "image", Some(" The lighthouse "));
    let id = kept(&film.in_one_step(keep_it.clone()));

    let picture = asset(film, id);
    assert_eq!(picture.name, "The lighthouse");
    assert_eq!(picture.kind(), MediaKind::Image);
    assert!(!picture.user_media, "it was made from words alone");
    assert_eq!(endpoints(&picture), [TEXT_TO_IMAGE_ENDPOINT].into());
    assert_eq!(files_under(&bundle.join("blobs")), blobs, "nothing copied");

    // The same again is that one, whatever it is to be called now.
    let before = film.snapshot();
    assert_eq!(kept(&film.send(keep_it)), id);
    let unnamed = keep(film, still, "image", None);
    assert_eq!(kept(&film.send(unnamed)), id);
    assert_eq!(film.snapshot(), before);
    let taken = keep(film, video, "video", None);
    let taken = kept(&film.send(taken));
    assert_eq!(film.newest_take()[0].asset, taken, "the Take has it");

    let other = film.create_shot("Harbour");
    film.turn_to(other);
    let source = film.add("asset_source", [("asset", ParamValue::Asset(id))]);
    let text = ParamValue::Text("It gets dark".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let video = moving(film, prompt, (source, "media"));
    film.set_output(video);
    run(film);
    let made = film.newest_take()[0].asset;
    let both = [TEXT_TO_IMAGE_ENDPOINT, IMAGE_TO_VIDEO_ENDPOINT];
    assert_eq!(endpoints(&asset(film, made)), both.into());
}

#[test]
fn a_still_on_the_way_is_kept_in_process() {
    in_process(a_still_on_the_way_is_kept);
}

#[test]
fn a_still_on_the_way_is_kept_over_json_rpc() {
    over_json_rpc(a_still_on_the_way_is_kept);
}

/// What can't be kept is refused with the reason.
fn what_there_is_not_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let (prompt, still) = still(film, "A lighthouse");
    film.set_output(still);
    let (owner, image) = (film.owner, PortRef::new(still, "image"));
    let before = film.snapshot();
    let refused = |film: &mut Film, node, port: &str, name| {
        let command = keep(film, node, port, name);
        film.refusal(command)
    };

    let missing = Error::NoResultToKeep {
        owner,
        output: image,
    };
    assert_eq!(refused(film, still, "image", None), missing);
    assert!(missing.to_string().contains("run Node"), "{missing}");
    let not_media = Error::OutputIsNotMedia {
        owner,
        output: PortRef::new(prompt, "text"),
        makes: PortType::Text,
    };
    assert_eq!(refused(film, prompt, "text", None), not_media);
    let input = PortRef::new(still, "prompt");
    let no_output = Error::OutputNotFound {
        owner,
        output: input,
    };
    assert_eq!(refused(film, still, "prompt", None), no_output);
    let nobody = NodeId(99);
    let no_node = Error::NodeNotFound { node: nobody };
    assert_eq!(refused(film, nobody, "image", None), no_node);
    assert!(matches!(
        refused(film, still, "image", Some("  ")),
        Error::InvalidArgument { .. }
    ));
    assert_eq!(film.snapshot(), before);

    for (node_type, port, makes) in [
        ("set_source", "camera", PortType::Camera),
        ("pose", "poses", PortType::PoseTrack),
        ("text_to_speech", "words", PortType::Words),
    ] {
        let node = film.add(node_type, []);
        let output = PortRef::new(node, port);
        let why = Error::OutputIsNotMedia {
            owner,
            output,
            makes,
        };
        assert_eq!(refused(film, node, port, None), why);
        let (project, owner) = (film.project, film.owner);
        film.send(Command::RemoveNode {
            project,
            owner,
            node,
        });
    }

    // What it made before isn't what it gives now, until that is undone.
    run(film);
    let text = ParamValue::Text("A harbour".to_owned());
    film.set_param(prompt, "text", Some(text));
    assert_eq!(refused(film, still, "image", None), missing);
    let project = film.project;
    film.send(Command::Undo { project });
    let now = keep(film, still, "image", None);
    film.send(now);
}

#[test]
fn what_there_is_not_is_refused_in_process() {
    in_process(what_there_is_not_is_refused);
}

#[test]
fn what_there_is_not_is_refused_over_json_rpc() {
    over_json_rpc(what_there_is_not_is_refused);
}

#[test]
fn what_is_kept_outlives_the_cache_and_nothing_else_can_be_kept_then() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let (prompt, still) = still(film, "A lighthouse");
    let video = moving(film, prompt, (still, "image"));
    film.set_output(video);
    run(film);
    let shot = film.shot;
    let keep_it = keep(film, still, "image", None);
    let id = kept(&film.send(keep_it));
    let picture = asset(film, id);
    assert_eq!(picture.name, format!("{} Node {still} image", film.owner));

    std::fs::remove_dir_all(root.cache_dir()).unwrap();
    let bundle = root.bundles().join("Lighthouse.studio");
    let root = root.restart();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::reopened(studio, &bundle, shot);

    assert_eq!(asset(film, id), picture);
    let bytes = std::fs::read(common::blob(&bundle, &picture.blob.to_hex())).unwrap();
    assert_eq!(BlobHash::of(&bytes), picture.blob);
    let gone = keep(film, video, "video", None);
    assert!(matches!(film.refusal(gone), Error::NoResultToKeep { .. }));
}

/// A result that the cache has from another project is brought in first.
#[test]
fn what_another_project_made_is_kept_with_its_bytes() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let (_, made) = still(film, "A lighthouse");
    film.set_output(made);
    run(film);
    let sequel = root.bundles().join("Sequel");
    std::fs::create_dir(&sequel).unwrap();
    let film = &mut Film::new(studio, &sequel, 24, (128, 96));
    let (_, still) = still(film, "A lighthouse");

    let keep_it = keep(film, still, "image", None);
    let id = kept(&film.send(keep_it));

    let hash = asset(film, id).blob;
    let file = common::blob(&sequel.join("Lighthouse.studio"), &hash.to_hex());
    assert_eq!(BlobHash::of(&std::fs::read(file).unwrap()), hash);
}

#[test]
fn what_is_made_from_the_users_media_is_kept_as_theirs() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    let photo = film.import(&lighthouse());
    let source = film.add("asset_source", [("asset", ParamValue::Asset(photo))]);
    let edges = film.add("edges", []);
    film.connect((source, "media"), (edges, "media"));
    film.set_output(edges);
    run(film);

    let keep_it = keep(film, edges, "edges", Some("Edges"));
    let id = kept(&film.send(keep_it));
    let edges = asset(film, id);
    assert!(edges.user_media);
    assert_eq!(edges.made_with, []);
    // What the source gives is the photo itself.
    let original = keep(film, source, "media", Some("Another"));
    assert_eq!(kept(&film.send(original)), photo);
}

#[test]
fn what_a_cue_sounds_like_is_kept() {
    let root = TestRoot::new();
    let studio = &mut InProcess::new(&root.engine);
    let film = &mut Film::new(studio, root.bundles(), 24, (128, 96));
    film.owner = film.create_cue("Waves", None).into();
    let waves = film.import(&fixture("tone.wav"));
    let source = film.add("asset_source", [("asset", ParamValue::Asset(waves))]);
    let quieter = film.add("gain", []);
    film.connect((source, "media"), (quieter, "audio"));
    film.set_output(quieter);
    run(film);

    let keep_it = keep(film, quieter, "audio", None);
    let id = kept(&film.send(keep_it));

    assert_eq!(asset(film, id).kind(), MediaKind::Audio);
}
