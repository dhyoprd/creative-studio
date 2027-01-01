//! Ticket #333: lights stand in Locations and in Shots' Sets as Set Pieces do,
//! and a Location may have one environment, which a Shot may hide.

mod common;

use std::path::Path;

use common::TestRoot;
use common::faces::still_of;
use common::film::Film;
use common::harbour::{Harbour, metres, move_to, placed, placing, resolved};
use common::sounds::{in_process, over_json_rpc};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Request};
use studio_core::{
    AssetId, Color, Environment, EnvironmentKind, Error, LightChange, LightKind, LightSettings,
    LightingProblem, Millionths, SceneId, SetHolder, SetItemId, SetItemKind, SetPieceChange,
    ShotId,
};

fn number(value: f64) -> Millionths {
    Millionths::new(value).unwrap()
}

/// A white light of this brightness.
fn white(kind: LightKind, brightness: f64) -> LightSettings {
    LightSettings {
        kind,
        color: Color::WHITE,
        brightness: number(brightness),
    }
}

fn bulb(brightness: f64) -> LightSettings {
    let position = metres([0.0, 2.0, 0.0]);
    white(LightKind::Point { position }, brightness)
}

fn shining(film: &Film, holder: SetHolder, name: Option<&str>, settings: LightSettings) -> Command {
    Command::PlaceLight {
        project: film.project,
        holder,
        name: name.map(str::to_owned),
        settings,
    }
}

fn brighter(brightness: f64) -> LightChange {
    LightChange {
        brightness: Some(number(brightness)),
        ..LightChange::default()
    }
}

/// The lights in `shot`: names, and how bright.
fn lights(film: &mut Film, shot: ShotId) -> Vec<(String, f64)> {
    let lights = resolved(film, shot).lights.into_iter();
    let light = lights.map(|light| (light.name, light.settings.brightness.value()));
    light.collect()
}

fn named<const N: usize>(lights: [(&str, f64); N]) -> Vec<(String, f64)> {
    lights.map(|(name, x)| (name.to_owned(), x)).to_vec()
}

fn lights_are_inherited_hidden_and_changed_as_set_pieces_are(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, boat],
        cube,
        ..
    } = Harbour::new(film);
    let project = film.project;
    let shared = SetHolder::Scene(scene);

    let lamp = shining(film, shared, Some(" Lamp "), bulb(40.0));
    let lamp = placed(film.in_one_step(lamp));
    let sun = LightKind::Directional {
        direction: metres([0.0, -2.0, 0.0]),
    };
    let sun = shining(film, shared, None, white(sun, 1000.0));
    let sun = placed(film.in_one_step(sun));
    let torch = LightKind::Spot {
        position: metres([1.0, 1.0, 1.0]),
        direction: metres([0.0, 0.0, -1.0]),
        inner: number(10.0),
        outer: number(20.0),
    };
    let torch = shining(film, SetHolder::Shot(boat), None, white(torch, 5.0));
    let torch = placed(film.in_one_step(torch));
    let crate_ = placing(film, shared, cube, "Crate", 0.0);
    let crate_ = placed(film.in_one_step(crate_));
    assert!(lamp < sun && sun < torch && torch < crate_);

    let both = named([("Lamp", 40.0), ("Directional light", 1000.0)]);
    assert_eq!(lights(film, quay), both);
    let three = [
        ("Lamp", 40.0),
        ("Directional light", 1000.0),
        ("Spot light", 5.0),
    ];
    assert_eq!(lights(film, boat), named(three));
    let LightKind::Directional { direction } = resolved(film, quay).lights[1].settings.kind else {
        panic!("it was a directional light");
    };
    assert_eq!(direction, metres([0.0, -1.0, 0.0]));

    let hide = Command::HideSetItem {
        project,
        shot: quay,
        item: sun,
    };
    film.in_one_step(hide);
    assert_eq!(lights(film, quay), named([("Lamp", 40.0)]));
    film.in_one_step(Command::ShowSetItem {
        project,
        shot: quay,
        item: sun,
    });
    assert_eq!(lights(film, quay), both);

    film.in_one_step(Command::UpdateLight {
        project,
        item: lamp,
        change: brighter(60.0),
    });
    assert_eq!(lights(film, boat)[0].1, 60.0);
    let dimmed = film.in_one_step(Command::UpdateLightInShot {
        project,
        shot: quay,
        item: lamp,
        change: brighter(3.0),
    });
    assert!(placed(dimmed) > crate_, "no id is used again");
    let here = named([("Directional light", 1000.0), ("Lamp", 3.0)]);
    assert_eq!(lights(film, quay), here);
    assert_eq!(lights(film, boat)[0].1, 60.0);

    film.in_one_step(Command::RemoveSetItem { project, item: sun });
    assert_eq!(lights(film, quay), named([("Lamp", 3.0)]));
    assert_eq!(resolved(film, quay).set_pieces.len(), 1);
}

#[test]
fn lights_are_inherited_hidden_and_changed_as_set_pieces_are_in_process() {
    in_process(lights_are_inherited_hidden_and_changed_as_set_pieces_are);
}

#[test]
fn lights_are_inherited_hidden_and_changed_as_set_pieces_are_over_json_rpc() {
    over_json_rpc(lights_are_inherited_hidden_and_changed_as_set_pieces_are);
}

/// A picture of this size in the project.
fn picture(film: &mut Film, dir: &Path, name: &str, size: (u32, u32)) -> AssetId {
    film.import(&still_of(dir, name, size, &[]))
}

fn sky(asset: AssetId, turn: f64) -> Environment {
    Environment {
        kind: EnvironmentKind::Picture {
            asset,
            turn: number(turn),
        },
        brightness: number(2.0),
    }
}

fn flat(color: [f64; 3]) -> Environment {
    Environment {
        kind: EnvironmentKind::Color(Color(color.map(number))),
        brightness: Millionths::ONE,
    }
}

/// What surrounds `shot`.
fn around(film: &mut Film, shot: ShotId) -> Option<Environment> {
    let found = resolved(film, shot).environment;
    found.map(|found| found.environment)
}

fn a_location_has_one_environment_that_a_shot_may_hide(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, boat],
        unplaced,
        ..
    } = Harbour::new(film);
    let project = film.project;
    let dusk = picture(film, bundles, "dusk", (64, 32));
    let set = |environment| Command::SetEnvironment {
        project,
        scene,
        environment,
    };

    film.in_one_step(set(Some(flat([0.1, 0.2, 0.4]))));
    assert_eq!(around(film, quay), Some(flat([0.1, 0.2, 0.4])));
    film.in_one_step(set(Some(sky(dusk, -90.0))));
    assert_eq!(around(film, quay), Some(sky(dusk, 270.0)));
    assert_eq!(around(film, unplaced), None, "it has no Location");
    let found = resolved(film, boat).environment.unwrap();
    let blob = film.media().last().unwrap().1;
    assert_eq!(found.media.unwrap().blob, blob);

    let hide = Command::HideEnvironment {
        project,
        shot: quay,
    };
    let show = Command::ShowEnvironment {
        project,
        shot: quay,
    };
    film.in_one_step(hide.clone());
    let before = film.snapshot();
    film.send(hide);
    film.send(set(Some(sky(dusk, 270.0))));
    assert_eq!(film.snapshot(), before, "nothing was to be changed");
    assert_eq!(around(film, quay), None);
    assert_eq!(around(film, boat), Some(sky(dusk, 270.0)));

    // It hides whichever there is, and goes on doing so wherever it goes.
    film.send(set(Some(flat([1.0, 1.0, 1.0]))));
    move_to(film, quay, None);
    move_to(film, quay, Some(scene));
    assert_eq!(around(film, quay), None);
    film.in_one_step(show);
    assert_eq!(around(film, quay), Some(flat([1.0, 1.0, 1.0])));
    film.in_one_step(set(None));
    assert_eq!(around(film, quay), None);
}

#[test]
fn a_location_has_one_environment_that_a_shot_may_hide_in_process() {
    in_process(a_location_has_one_environment_that_a_shot_may_hide);
}

#[test]
fn a_location_has_one_environment_that_a_shot_may_hide_over_json_rpc() {
    over_json_rpc(a_location_has_one_environment_that_a_shot_may_hide);
}

fn what_cannot_shine_is_refused(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour { scene, cube, .. } = Harbour::new(film);
    let project = film.project;
    let square = picture(film, bundles, "square", (64, 64));
    let shared = SetHolder::Scene(scene);
    let lamp = shining(film, shared, Some("Lamp"), bulb(40.0));
    let lamp = placed(film.send(lamp));
    let crate_ = placing(film, shared, cube, "Crate", 0.0);
    let crate_ = placed(film.send(crate_));
    let place = |kind, brightness| shining(film, shared, None, white(kind, brightness));
    let nowhere = LightKind::Directional {
        direction: [Millionths::ZERO; 3],
    };
    let no_cone = LightKind::Spot {
        position: metres([0.0; 3]),
        direction: metres([0.0, -1.0, 0.0]),
        inner: number(30.0),
        outer: number(30.0),
    };
    let change = |item, change| Command::UpdateLight {
        project,
        item,
        change,
    };
    let environment = |scene, environment| Command::SetEnvironment {
        project,
        scene,
        environment: Some(environment),
    };
    let refused = |problem| Error::LightingRefused { problem };
    let another = |item, kind| Error::SetItemIsOfAnotherKind { item, kind };
    let (gone, nobody) = (SetItemId(99), ShotId(99));
    let dark = Environment {
        brightness: number(-1.0),
        ..flat([0.0; 3])
    };
    let commands = [
        (
            place(bulb(1.0).kind, -1.0),
            refused(LightingProblem::NegativeBrightness),
        ),
        (place(nowhere, 1.0), refused(LightingProblem::NoDirection)),
        (place(no_cone, 1.0), refused(LightingProblem::NotACone)),
        (
            change(
                lamp,
                LightChange {
                    color: Some(Color([1.0, 1.1, 0.0].map(number))),
                    ..LightChange::default()
                },
            ),
            refused(LightingProblem::ColorOutOfRange),
        ),
        (
            change(gone, brighter(1.0)),
            Error::SetItemNotFound { item: gone },
        ),
        (
            change(crate_, brighter(1.0)),
            another(crate_, SetItemKind::SetPiece),
        ),
        (
            Command::UpdateSetPiece {
                project,
                item: lamp,
                change: SetPieceChange {
                    name: Some("Crate".to_owned()),
                    ..SetPieceChange::default()
                },
            },
            another(lamp, SetItemKind::Light),
        ),
        (
            environment(scene, sky(square, 0.0)),
            Error::AssetIsNotAnEnvironment { asset: square },
        ),
        (
            environment(scene, sky(cube, 0.0)),
            Error::AssetIsNotAnEnvironment { asset: cube },
        ),
        (
            environment(scene, sky(AssetId(99), 0.0)),
            Error::AssetNotFound { asset: AssetId(99) },
        ),
        (
            environment(scene, dark),
            refused(LightingProblem::NegativeBrightness),
        ),
        (
            environment(SceneId(99), flat([0.0; 3])),
            Error::SceneNotFound { scene: SceneId(99) },
        ),
        (
            Command::HideEnvironment {
                project,
                shot: nobody,
            },
            Error::ShotNotFound { shot: nobody },
        ),
    ];
    let before = film.snapshot();
    for (command, expected) in commands {
        assert_eq!(film.refusal(command.clone()), expected, "{command:?}");
    }
    let nothing = change(lamp, LightChange::default());
    assert!(matches!(
        film.refusal(nothing),
        Error::InvalidArgument { .. }
    ));
    assert_eq!(film.snapshot(), before);
}

#[test]
fn what_cannot_shine_is_refused_in_process() {
    in_process(what_cannot_shine_is_refused);
}

#[test]
fn what_cannot_shine_is_refused_over_json_rpc() {
    over_json_rpc(what_cannot_shine_is_refused);
}

#[test]
fn a_project_keeps_its_lights_and_environments() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, _],
        ..
    } = Harbour::new(film);
    let project = film.project;
    let dusk = picture(film, root.bundles(), "dusk", (64, 32));
    film.send(shining(film, SetHolder::Scene(scene), None, bulb(40.0)));
    let last = placed(film.send(shining(film, SetHolder::Shot(quay), None, bulb(1.0))));
    film.send(Command::SetEnvironment {
        project,
        scene,
        environment: Some(sky(dusk, 45.5)),
    });
    film.send(Command::HideEnvironment {
        project,
        shot: quay,
    });
    film.send(Command::RemoveSetItem {
        project,
        item: last,
    });
    let before = film.snapshot();
    film.send(Command::CloseProject { project });

    let bundle = root.bundles().join("Lighthouse.studio");
    let film = &mut Film::reopened(&mut studio, &bundle, quay);

    assert_eq!(film.snapshot(), before);
    let next = shining(film, SetHolder::Shot(quay), None, bulb(2.0));
    assert!(placed(film.send(next)) > last, "no id is used again");
}

#[test]
fn lighting_damaged_outside_the_app_is_not_opened_as_another() {
    let long = "json_set(location, '$.lights[0].kind.directional.direction', json('[0,-5,0]'))";
    let twice = "json_set(location, '$.lights[1]', json_extract(location, '$.lights[0]'))";
    let turned = "json_set(location, '$.environment.kind.picture.turn', 725000000)";
    for (damage, why) in [
        (long, "Set Item 1 isn't written as it is kept"),
        (twice, "more than one Set Item 1"),
        (turned, "the environment of Scene 1 isn't written"),
    ] {
        let root = TestRoot::new();
        let mut studio = InProcess::new(&root.engine);
        let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
        let Harbour { scene, .. } = Harbour::new(film);
        let project = film.project;
        let dusk = picture(film, root.bundles(), "dusk", (64, 32));
        let sun = LightKind::Directional {
            direction: metres([0.0, -1.0, 0.0]),
        };
        let sun = shining(film, SetHolder::Scene(scene), None, white(sun, 1.0));
        assert_eq!(placed(film.send(sun)), SetItemId(1));
        film.send(Command::SetEnvironment {
            project,
            scene,
            environment: Some(sky(dusk, 0.0)),
        });
        film.send(Command::CloseProject { project });
        let bundle = root.bundles().join("Lighthouse.studio");
        let database = rusqlite::Connection::open(bundle.join("project.sqlite")).unwrap();
        let damaged = database.execute(&format!("UPDATE scene SET location = {damage}"), []);
        assert_eq!(damaged, Ok(1));
        drop(database);

        let refused = studio.request(Request::new(Command::OpenProject { path: bundle }));

        match refused {
            Err(Error::NotAProject { reason, .. }) => assert!(reason.contains(why), "{reason}"),
            other => panic!("expected a damaged project, got {other:?}"),
        }
    }
}

/// A light and the environment count for what a Set source gives, and taking
/// them away gives the old key back.
fn what_lights_a_set_counts_in_its_key(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let Harbour {
        scene,
        shots: [quay, _],
        ..
    } = Harbour::new(film);
    let project = film.project;
    film.turn_to(quay);
    let source = film.add("set_source", []);
    let key = |film: &mut Film| film.keys()[&source];
    let empty = key(film);

    let lamp = shining(film, SetHolder::Scene(scene), None, bulb(40.0));
    let item = placed(film.send(lamp));
    let lit = key(film);
    assert_ne!(lit, empty);
    film.send(Command::UpdateLight {
        project,
        item,
        change: LightChange {
            name: Some("Lamp".to_owned()),
            ..LightChange::default()
        },
    });
    assert_eq!(key(film), lit, "a name isn't seen");
    film.send(Command::SetEnvironment {
        project,
        scene,
        environment: Some(flat([0.5; 3])),
    });
    assert_ne!(key(film), lit);
    film.send(Command::HideEnvironment {
        project,
        shot: quay,
    });
    assert_eq!(key(film), lit);
    film.send(Command::RemoveSetItem { project, item });
    assert_eq!(key(film), empty);
}

#[test]
fn what_lights_a_set_counts_in_its_key_in_process() {
    in_process(what_lights_a_set_counts_in_its_key);
}
