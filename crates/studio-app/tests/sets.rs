//! Ticket #332: what stands in a Scene's Location stands in each of its Shots,
//! unless a Shot hides it, and a Shot has Set Pieces of its own beside that.

mod common;

use std::path::Path;

use common::film::Film;
use common::harbour::{Harbour, metres, move_to, placed, placing, resolved, scene, shape};
use common::sounds::{in_process, over_json_rpc};
use common::studio::{InProcess, Studio};
use common::{TestRoot, copy_folder};
use studio_core::api::{Command, Request, RunOutcome};
use studio_core::{
    AssetId, CameraMove, Correction, Error, Millionths, MoveDirection, ParamValue, Rational,
    SceneId, SetHolder, SetItemId, SetPieceChange, ShotId, SimpleShape, TransformProblem,
};

fn moved(x: f64) -> SetPieceChange {
    SetPieceChange {
        position: Some(metres([x, 0.0, 0.0])),
        ..SetPieceChange::default()
    }
}

/// What stands in `shot`: names, and how far along x.
fn standing(film: &mut Film, shot: ShotId) -> Vec<(String, f64)> {
    let pieces = resolved(film, shot).set_pieces.into_iter();
    let piece = pieces.map(|found| {
        let x = found.piece.transform.position[0].value();
        (found.piece.name, x)
    });
    piece.collect()
}

fn names(film: &mut Film, shot: ShotId) -> Vec<String> {
    let standing = standing(film, shot).into_iter();
    standing.map(|(name, _)| name).collect()
}

fn shots_inherit_hide_and_change_what_stands_in_a_location(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, boat],
        unplaced,
        cube,
    } = Harbour::new(film);
    let project = film.project;

    let shared = SetHolder::Scene(scene);
    let barrel = placing(film, shared, cube, "Barrel", 1.0);
    let barrel = placed(film.in_one_step(barrel));
    let bollard = placing(film, shared, cube, " Bollard ", 2.0);
    let bollard = placed(film.in_one_step(bollard));
    let rope = placing(film, SetHolder::Shot(boat), cube, "Rope", 3.0);
    let rope = placed(film.in_one_step(rope));
    let buoy = placing(film, SetHolder::Shot(unplaced), cube, "Buoy", 4.0);
    placed(film.in_one_step(buoy));

    assert_eq!(names(film, quay), ["Barrel", "Bollard"]);
    assert_eq!(names(film, boat), ["Barrel", "Bollard", "Rope"]);
    assert_eq!(names(film, unplaced), ["Buoy"], "it has no Location");

    // Hidden in one Shot, and no more than once.
    let (shot, item) = (quay, barrel);
    let hide = Command::HideSetItem {
        project,
        shot,
        item,
    };
    film.in_one_step(hide.clone());
    assert_eq!(names(film, quay), ["Bollard"]);
    assert_eq!(names(film, boat), ["Barrel", "Bollard", "Rope"]);
    let before = film.snapshot();
    film.send(hide);
    assert_eq!(film.snapshot(), before);

    // Changed for all, wherever it is seen.
    film.in_one_step(Command::UpdateSetPiece {
        project,
        item: barrel,
        change: moved(1.5),
    });
    assert_eq!(standing(film, boat)[0], ("Barrel".to_owned(), 1.5));
    let show = Command::ShowSetItem {
        project,
        shot,
        item,
    };
    film.in_one_step(show.clone());
    assert_eq!(standing(film, quay)[0], ("Barrel".to_owned(), 1.5));
    let before = film.snapshot();
    film.send(show);
    assert_eq!(film.snapshot(), before);

    // What changes nothing isn't a step.
    film.send(Command::UpdateSetPiece {
        project,
        item: barrel,
        change: moved(1.5),
    });
    assert_eq!(film.snapshot(), before);

    // Changed here alone, as one step, and no more than once.
    let copy = placed(film.in_one_step(Command::UpdateSetPieceInShot {
        project,
        shot: boat,
        item: bollard,
        change: moved(9.0),
    }));
    let again = Command::UpdateSetPieceInShot {
        project,
        shot: boat,
        item: bollard,
        change: moved(8.0),
    };
    let hidden = Error::SetItemIsHidden {
        shot: boat,
        item: bollard,
    };
    assert_eq!(film.refusal(again), hidden);
    let here = [("Barrel", 1.5), ("Rope", 3.0), ("Bollard", 9.0)];
    let here = here.map(|(name, x)| (name.to_owned(), x));
    assert_eq!(standing(film, boat), here);
    assert_eq!(standing(film, quay)[1], ("Bollard".to_owned(), 2.0));

    film.in_one_step(Command::RemoveSetItem {
        project,
        item: rope,
    });
    film.in_one_step(Command::RemoveSetItem {
        project,
        item: barrel,
    });
    assert_eq!(names(film, boat), ["Bollard"]);
    let next = placing(film, shared, cube, "Net", 0.0);
    let next = placed(film.send(next));
    assert!(next > copy, "no id is used again");
}

#[test]
fn shots_inherit_hide_and_change_what_stands_in_a_location_in_process() {
    in_process(shots_inherit_hide_and_change_what_stands_in_a_location);
}

#[test]
fn shots_inherit_hide_and_change_what_stands_in_a_location_over_json_rpc() {
    over_json_rpc(shots_inherit_hide_and_change_what_stands_in_a_location);
}

/// What a Shot hides and has of its own goes with it, and waits where it has no
/// use.
fn a_shot_that_moves_keeps_its_own(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene: harbour,
        shots: [quay, boat],
        cube,
        ..
    } = Harbour::new(film);
    let project = film.project;
    let market = scene(film, "Market");
    let mut place = |holder, name| placed(film.send(placing(film, holder, cube, name, 0.0)));
    let barrel = place(SetHolder::Scene(harbour), "Barrel");
    place(SetHolder::Scene(harbour), "Bollard");
    place(SetHolder::Scene(market), "Stall");
    place(SetHolder::Shot(quay), "Lamp");
    film.send(Command::HideSetItem {
        project,
        shot: quay,
        item: barrel,
    });
    assert_eq!(names(film, quay), ["Bollard", "Lamp"]);

    move_to(film, quay, Some(market));
    assert_eq!(names(film, quay), ["Stall", "Lamp"]);
    move_to(film, quay, None);
    assert_eq!(names(film, quay), ["Lamp"]);
    move_to(film, quay, Some(harbour));
    assert_eq!(names(film, quay), ["Bollard", "Lamp"], "still hidden");

    // The Location goes with its Scene, and comes back with it.
    move_to(film, boat, Some(market));
    film.in_one_step(Command::DeleteScene {
        project,
        scene: harbour,
    });
    assert_eq!(
        film.refusal(Command::ResolveSet {
            project,
            shot: quay,
        }),
        Error::ShotNotFound { shot: quay }
    );
    film.send(Command::Undo { project });
    assert_eq!(names(film, quay), ["Bollard", "Lamp"]);
}

#[test]
fn a_shot_that_moves_keeps_its_own_in_process() {
    in_process(a_shot_that_moves_keeps_its_own);
}

fn what_cannot_stand_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, _],
        unplaced,
        cube,
    } = Harbour::new(film);
    let project = film.project;
    let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let picture = film.import(&picture);
    let (shared, own) = (SetHolder::Scene(scene), SetHolder::Shot(quay));
    let barrel = placing(film, shared, cube, "Barrel", 0.0);
    let barrel = placed(film.send(barrel));
    let lamp = placing(film, own, cube, "Lamp", 0.0);
    let lamp = placed(film.send(lamp));
    let (gone, nobody) = (SetItemId(99), ShotId(99));
    let change = |change| Command::UpdateSetPiece {
        project,
        item: barrel,
        change,
    };
    let none = SetPieceChange::default;
    let hide = |shot, item| Command::HideSetItem {
        project,
        shot,
        item,
    };
    let not_inherited = |shot, item| Error::SetItemNotInherited { shot, item };
    let refused = |problem| Error::TransformRefused { problem };
    let before = film.snapshot();

    for (command, expected) in [
        (
            placing(film, shared, AssetId(99), "Ghost", 0.0),
            Error::AssetNotFound { asset: AssetId(99) },
        ),
        (
            placing(film, shared, picture, "Picture", 0.0),
            Error::AssetIsNotThreeD { asset: picture },
        ),
        (
            placing(film, SetHolder::Scene(SceneId(99)), cube, "Barrel", 0.0),
            Error::SceneNotFound { scene: SceneId(99) },
        ),
        (
            placing(film, SetHolder::Shot(nobody), cube, "Barrel", 0.0),
            Error::ShotNotFound { shot: nobody },
        ),
        (
            change(SetPieceChange {
                asset: Some(picture),
                ..none()
            }),
            Error::AssetIsNotThreeD { asset: picture },
        ),
        (
            change(SetPieceChange {
                scale: Some(metres([1.0, 0.0, 1.0])),
                ..none()
            }),
            refused(TransformProblem::NoScale),
        ),
        (
            change(SetPieceChange {
                rotation: Some([Millionths::ZERO; 4]),
                ..none()
            }),
            refused(TransformProblem::NoRotation),
        ),
        (
            Command::RemoveSetItem {
                project,
                item: gone,
            },
            Error::SetItemNotFound { item: gone },
        ),
        (hide(quay, gone), Error::SetItemNotFound { item: gone }),
        (hide(quay, lamp), not_inherited(quay, lamp)),
        (hide(unplaced, barrel), not_inherited(unplaced, barrel)),
        (hide(nobody, barrel), Error::ShotNotFound { shot: nobody }),
        (
            Command::UpdateSetPieceInShot {
                project,
                shot: quay,
                item: lamp,
                change: moved(1.0),
            },
            not_inherited(quay, lamp),
        ),
        (
            Command::ShowSetItem {
                project,
                shot: unplaced,
                item: barrel,
            },
            not_inherited(unplaced, barrel),
        ),
    ] {
        assert_eq!(film.refusal(command.clone()), expected, "{command:?}");
    }
    let no_change_here = Command::UpdateSetPieceInShot {
        project,
        shot: quay,
        item: barrel,
        change: none(),
    };
    let blank = placing(film, shared, cube, " ", 0.0);
    for command in [blank, change(none()), no_change_here] {
        assert!(matches!(
            film.refusal(command),
            Error::InvalidArgument { .. }
        ));
    }
    assert_eq!(film.snapshot(), before);
}

#[test]
fn what_cannot_stand_is_refused_in_process() {
    in_process(what_cannot_stand_is_refused);
}

#[test]
fn what_cannot_stand_is_refused_over_json_rpc() {
    over_json_rpc(what_cannot_stand_is_refused);
}

/// What is paid for by the camera alone isn't paid for again when a chair moves.
fn only_what_is_seen_counts_in_a_key(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, _],
        cube,
        ..
    } = Harbour::new(film);
    let project = film.project;
    film.turn_to(quay);
    film.send(Command::ApplyCameraMoves {
        project,
        shot: quay,
        moves: vec![CameraMove {
            direction: MoveDirection::DollyIn,
            amount: Millionths::ONE,
            start: Rational::ZERO,
            end: Rational::whole(1),
        }],
    });
    let text = ParamValue::Text("A harbour".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let set = film.add("set_source", []);
    let second = ParamValue::Rational(Rational::whole(1));
    let video = film.add("text_to_video", [("duration", second)]);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((set, "camera"), (video, "camera"));
    film.set_output(video);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let jobs = film.jobs().len();
    let empty = film.keys();

    let item = placing(film, SetHolder::Scene(scene), cube, "Barrel", 1.0);
    let item = placed(film.send(item));
    let with_barrel = film.keys();
    assert_ne!(with_barrel[&set], empty[&set]);
    assert_eq!(with_barrel[&video], empty[&video]);

    let change = |change| Command::UpdateSetPiece {
        project,
        item,
        change,
    };
    film.send(change(SetPieceChange {
        name: Some("Box".to_owned()),
        ..SetPieceChange::default()
    }));
    assert_eq!(film.keys(), with_barrel, "a name isn't seen");
    film.send(Command::HideSetItem {
        project,
        shot: quay,
        item,
    });
    assert_eq!(film.keys(), empty);
    film.send(Command::ShowSetItem {
        project,
        shot: quay,
        item,
    });
    assert_eq!(film.keys(), with_barrel);
    film.send(change(moved(2.0)));
    assert_ne!(film.keys()[&set], with_barrel[&set]);

    let takes = film.takes();
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), jobs, "nothing was paid for again");
    assert_eq!(film.takes(), takes);
}

#[test]
fn only_what_is_seen_counts_in_a_key_in_process() {
    in_process(only_what_is_seen_counts_in_a_key);
}

/// One Asset stands in two Shots, and another in a third.
fn a_correction_counts_wherever_the_asset_stands(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, boat],
        unplaced,
        cube,
    } = Harbour::new(film);
    let project = film.project;
    let ball = shape(film, SimpleShape::Ball);
    film.send(placing(film, SetHolder::Scene(scene), cube, "Crate", 1.0));
    film.send(placing(film, SetHolder::Shot(unplaced), ball, "Buoy", 0.0));
    let shots = [quay, boat, unplaced];
    let sources = shots.map(|shot| {
        film.turn_to(shot);
        film.add("set_source", [])
    });
    let keys = |film: &mut Film| {
        [0, 1, 2].map(|i| {
            film.turn_to(shots[i]);
            film.keys()[&sources[i]]
        })
    };
    let before = film.snapshot().project;
    let keys_before = keys(film);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let correct = |asset, rotation: [f64; 4], scale| Command::SetCorrection {
        project,
        asset,
        correction: Correction {
            rotation: rotation.map(|number| Millionths::new(number).unwrap()),
            scale: Millionths::new(scale).unwrap(),
        },
    };

    film.in_one_step(correct(cube, [0.0, 5.0, 0.0, 5.0], 2.5));

    let found = film.snapshot().project;
    let asset = found.asset(cube).unwrap();
    let old = before.asset(cube).unwrap();
    let kept = [0.0, half, 0.0, half].map(|number| Millionths::new(number).unwrap());
    assert_eq!(asset.correction.rotation, kept, "a rotation of length 1");
    assert_eq!(asset.correction.scale.value(), 2.5);
    assert_eq!((asset.blob, &asset.spec), (old.blob, &old.spec));
    assert_eq!(found.asset(ball), before.asset(ball));
    for shot in [quay, boat] {
        let set = resolved(film, shot);
        assert_eq!(set.set_pieces[0].correction, asset.correction);
    }
    let after = keys(film);
    assert_ne!(after[0], keys_before[0]);
    assert_ne!(after[1], keys_before[1]);
    assert_eq!(after[2], keys_before[2], "the ball is as it was");
    let now = film.snapshot();
    film.send(correct(cube, [0.0, half, 0.0, half], 2.5));
    assert_eq!(film.snapshot(), now, "it is so already");
    film.send(Command::Undo { project });
    assert_eq!(film.snapshot().project, before);
    assert_eq!(keys(film), keys_before);

    let refused = |problem| Error::TransformRefused { problem };
    let upright = [0.0, 0.0, 0.0, 1.0];
    let no_size = refused(TransformProblem::ScaleNotPositive);
    assert_eq!(film.refusal(correct(cube, upright, 0.0)), no_size);
    assert_eq!(film.refusal(correct(cube, upright, -1.0)), no_size);
    assert_eq!(
        film.refusal(correct(cube, [0.0; 4], 1.0)),
        refused(TransformProblem::NoRotation)
    );
    let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
    let picture = film.import(&picture);
    assert_eq!(
        film.refusal(correct(picture, upright, 2.0)),
        Error::AssetIsNotThreeD { asset: picture }
    );
    let asset = AssetId(99);
    assert_eq!(
        film.refusal(correct(asset, upright, 2.0)),
        Error::AssetNotFound { asset }
    );
}

#[test]
fn a_correction_counts_wherever_the_asset_stands_in_process() {
    in_process(a_correction_counts_wherever_the_asset_stands);
}

#[test]
fn a_correction_counts_wherever_the_asset_stands_over_json_rpc() {
    over_json_rpc(a_correction_counts_wherever_the_asset_stands);
}

#[test]
fn a_project_keeps_its_sets() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, boat],
        cube,
        ..
    } = Harbour::new(film);
    let project = film.project;
    let item = placing(film, SetHolder::Scene(scene), cube, "Barrel", 1.0);
    let item = placed(film.send(item));
    let last = placed(film.send(Command::UpdateSetPieceInShot {
        project,
        shot: quay,
        item,
        change: moved(2.0),
    }));
    film.send(Command::RemoveSetItem {
        project,
        item: last,
    });
    let before = film.snapshot();
    film.send(Command::CloseProject { project });

    let bundle = root.bundles().join("Lighthouse.studio");
    let film = &mut Film::reopened(&mut studio, &bundle, quay);

    assert_eq!(film.snapshot(), before);
    assert_eq!(names(film, quay), [""; 0]);
    assert_eq!(names(film, boat), ["Barrel"]);
    let next = placing(film, SetHolder::Shot(quay), cube, "Lamp", 0.0);
    assert!(placed(film.send(next)) > last);
}

#[test]
fn a_set_damaged_outside_the_app_is_not_opened_as_another() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let Harbour { scene, cube, .. } = Harbour::new(film);
    let project = film.project;
    film.send(placing(film, SetHolder::Scene(scene), cube, "Barrel", 1.0));
    film.send(Command::CloseProject { project });
    let bundle = root.bundles().join("Lighthouse.studio");
    let changed = rusqlite::Connection::open(bundle.join("project.sqlite"))
        .unwrap()
        .execute(
            "UPDATE scene SET location = json_set(location, '$.set_pieces[0].scale', json('[0,0,0]'))",
            [],
        );
    assert_eq!(changed, Ok(1));

    let refused = studio.request(Request::new(Command::OpenProject { path: bundle }));

    match refused {
        Err(Error::NotAProject { reason, .. }) => {
            assert!(reason.contains("scaled to nothing"), "{reason}");
        }
        other => panic!("expected a damaged project, got {other:?}"),
    }
}

/// `fixtures/m5_project` is a project and the cache beside it, as M5's engine
/// left them: a Shot whose video was made by its camera, and a Cue with a line.
#[test]
fn a_project_of_m5_opens_with_empty_locations_and_pays_for_nothing_again() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/m5_project");
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        copy_folder(&fixture.join("cache"), &config.cache_dir);
    });
    let bundle = root.bundles().join("Pilot.studio");
    copy_folder(&fixture.join("Pilot.studio"), &bundle);
    let mut studio = InProcess::new(&root.engine);

    let film = &mut Film::reopened(&mut studio, &bundle, ShotId(1));

    let project = film.snapshot().project;
    assert_eq!(project.storyboard.scenes[0].location, Default::default());
    let jobs = film.jobs().len();
    let owners = [film.owner, project.cues[0].id.into()];
    for owner in owners {
        film.owner = owner;
        let takes = film.takes();
        assert_eq!(film.run(), RunOutcome::Succeeded);
        assert_eq!(film.takes(), takes, "the same Take");
    }
    assert_eq!(film.jobs().len(), jobs);
}
