//! Ticket #196: a project's Characters through the Command/Event API, in
//! process and over JSON-RPC.

mod common;

use std::path::Path;

use common::TestRoot;
use common::film::Film;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Mutation, Reply, RunOutcome};
use studio_core::{
    AssetId, Character, CharacterId, CharacterProblem, CharacterReference, Crop, Error, MediaKind,
    ParamValue,
};

fn still() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png")
}

fn clip() -> std::path::PathBuf {
    let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
    media.join("counter-h264.mp4")
}

/// A client makes a cast, undoes and redoes each step of it, and finds it as
/// it was when it reopens the project.
fn a_client_manages_the_cast(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    let photo = film.import(&still());
    // An image a Run made is as good a reference as one from a file. It
    // shows a pattern, and no face is asked for.
    let prompt = film.add("prompt", [("text", ParamValue::Text("a robot".to_owned()))]);
    let made = film.add("text_to_image", []);
    film.connect((prompt, "text"), (made, "prompt"));
    film.set_output(made);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let assets = film.snapshot().project.assets;
    let [_, generated] = &assets[..] else {
        panic!("expected the photo and the picture, got {assets:?}");
    };
    assert_eq!(generated.kind(), MediaKind::Image);
    let generated = generated.id;

    let ana = film.create_character(" Ana ");
    film.await_change(Mutation::CreateCharacter);
    let bo = film.create_character("Bo");
    let crop = Crop {
        x: 320,
        y: 0,
        width: 960,
        height: 720,
    };
    let references = vec![
        CharacterReference {
            asset: photo,
            crop: Some(crop),
        },
        CharacterReference {
            asset: generated,
            crop: None,
        },
    ];
    let steps = [
        (
            Command::SetCharacterReferences {
                project,
                character: ana,
                references: references.clone(),
            },
            Mutation::SetCharacterReferences,
        ),
        (
            Command::RenameCharacter {
                project,
                character: bo,
                name: "Rex".to_owned(),
            },
            Mutation::RenameCharacter,
        ),
        (
            Command::DeleteCharacter {
                project,
                character: ana,
            },
            Mutation::DeleteCharacter,
        ),
    ];
    let mut seen = vec![film.characters()];
    for (command, mutation) in steps {
        film.send(command);
        film.await_change(mutation);
        seen.push(film.characters());
    }

    let character = |id, name: &str, references: &[CharacterReference]| Character {
        voice: None,
        id,
        name: name.to_owned(),
        references: references.to_vec(),
    };
    let expected = [
        vec![character(ana, "Ana", &[]), character(bo, "Bo", &[])],
        vec![character(ana, "Ana", &references), character(bo, "Bo", &[])],
        vec![
            character(ana, "Ana", &references),
            character(bo, "Rex", &[]),
        ],
        vec![character(bo, "Rex", &[])],
    ];
    assert_eq!(seen, expected);

    for step in expected.iter().rev().skip(1) {
        film.send(Command::Undo { project });
        assert_eq!(&film.characters(), step);
    }
    film.send(Command::Undo { project });
    film.send(Command::Undo { project });
    assert_eq!(film.characters(), []);
    film.send(Command::Redo { project });
    film.send(Command::Redo { project });
    for step in &expected[1..] {
        film.send(Command::Redo { project });
        assert_eq!(&film.characters(), step);
    }
    // An id is never handed out again, not even after its Character is gone.
    let cy = film.create_character("Cy");
    assert_eq!([ana, bo, cy], [1, 2, 3].map(CharacterId));
    // The name of a deleted Character is free again.
    film.send(Command::RenameCharacter {
        project,
        character: cy,
        name: "Ana".to_owned(),
    });
    film.send(Command::SetCharacterReferences {
        project,
        character: cy,
        references,
    });

    let cast = film.characters();
    let bundle = bundles.join("Lighthouse.studio");
    film.send(Command::CloseProject { project });
    let opened = film.send(Command::OpenProject { path: bundle });
    let Reply::Opened { project, .. } = opened else {
        panic!("expected Opened, got {opened:?}");
    };
    film.project = project;
    assert_eq!(film.characters(), cast);
    assert_eq!(film.create_character("Di"), CharacterId(4));
}

#[test]
fn a_client_manages_the_cast_in_process() {
    let root = TestRoot::new();
    a_client_manages_the_cast(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_client_manages_the_cast_over_json_rpc() {
    let engine = Headless::start();
    a_client_manages_the_cast(&mut engine.client(), &engine.bundles());
}

/// Each thing that can't be is refused with its own reason, and changes
/// nothing.
fn what_cannot_be_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    let photo = film.import(&still());
    let video = film.import(&clip());
    let ana = film.create_character("Ana");
    let bo = film.create_character("Bo");
    let before = film.snapshot();

    let name_taken = CharacterProblem::NameTaken {
        name: "Ana".to_owned(),
        character: ana,
    };
    let crop = |x, y, width, height| Crop {
        x,
        y,
        width,
        height,
    };
    let of = |asset, crop| CharacterReference { asset, crop };
    let outside = crop(1000, 0, 500, 720);
    let named = |name: &str| name.to_owned();
    let create = |name| Command::CreateCharacter {
        project,
        name: named(name),
    };
    let rename = |name| Command::RenameCharacter {
        project,
        character: bo,
        name: named(name),
    };
    let refer = |reference| Command::SetCharacterReferences {
        project,
        character: bo,
        references: vec![of(photo, None), reference],
    };
    for (command, problem) in [
        (create("  "), CharacterProblem::BlankName),
        (create("Ana"), name_taken.clone()),
        (rename(""), CharacterProblem::BlankName),
        (rename("Ana"), name_taken),
        (
            refer(of(video, None)),
            CharacterProblem::NotAnImage { asset: video },
        ),
        (
            refer(of(AssetId(99), None)),
            CharacterProblem::UnknownAsset { asset: AssetId(99) },
        ),
        (
            refer(of(photo, Some(crop(10, 10, 0, 50)))),
            CharacterProblem::EmptyCrop { asset: photo },
        ),
        (
            refer(of(photo, Some(outside))),
            CharacterProblem::CropOutside {
                asset: photo,
                crop: outside,
                width: 1280,
                height: 720,
            },
        ),
    ] {
        let refused = film.refusal(command);
        assert_eq!(refused, Error::CharacterRefused { problem });
    }

    let missing = CharacterId(99);
    for command in [
        Command::RenameCharacter {
            project,
            character: missing,
            name: named("Cy"),
        },
        Command::DeleteCharacter {
            project,
            character: missing,
        },
        Command::SetCharacterReferences {
            project,
            character: missing,
            references: vec![],
        },
    ] {
        let refused = film.refusal(command);
        assert_eq!(refused, Error::CharacterNotFound { character: missing });
    }
    assert_eq!(film.snapshot(), before);
}

#[test]
fn what_cannot_be_is_refused_in_process() {
    let root = TestRoot::new();
    what_cannot_be_is_refused(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn what_cannot_be_is_refused_over_json_rpc() {
    let engine = Headless::start();
    what_cannot_be_is_refused(&mut engine.client(), &engine.bundles());
}
