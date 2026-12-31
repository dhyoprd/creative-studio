//! Ticket #200: which references of a Character to send first, cut to what,
//! and which of them shows somebody else, on made-up faces. In process and
//! over JSON-RPC.

mod common;

use std::path::Path;

use common::TestRoot;
use common::faces::{SIZE, portrait, still};
use common::film::Film;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::Command;
use studio_core::{CharacterId, CharacterReference, Crop, ReferenceNote};
use studio_ml::test_provider::MadeUpFace;

const RATE: u32 = 24;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.faces = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-faces"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

/// Mara, shown by a picture of each of `faces`, and where each of them is in
/// the order suggested.
fn order_of(film: &mut Film, dir: &Path, faces: &[Vec<MadeUpFace>]) -> (CharacterId, Vec<usize>) {
    let files: Vec<_> = (faces.iter().enumerate())
        .map(|(at, faces)| still(dir, &format!("picture-{at}"), faces))
        .collect();
    let mara = film.cast("Mara", &files);
    let (found, suggested) = film.suggestion_for(mara);
    let place = |reference: &CharacterReference| {
        let same =
            |found: &studio_core::ReferenceFindings| found.reference.asset == reference.asset;
        found.iter().position(same).expect("one of hers")
    };
    (mara, suggested.iter().map(place).collect())
}

fn notes_of(film: &mut Film, character: CharacterId) -> Vec<Option<ReferenceNote>> {
    let found = film.references_of(character);
    found.into_iter().map(|found| found.note).collect()
}

fn a_large_sharp_face_that_looks_at_us_is_first(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let best = portrait(40);
    let small = MadeUpFace::new(40, (70, 50), 24);
    let turned = MadeUpFace {
        turned: true,
        ..best
    };
    let blurred = MadeUpFace {
        blurred: true,
        ..best
    };
    let faces = [vec![], vec![small], vec![blurred], vec![turned], vec![best]];

    let (mara, order) = order_of(&mut film, bundles, &faces);

    assert_eq!(order[0], 4, "{order:?}");
    assert_eq!(order[4], 0, "without a face it comes last: {order:?}");
    let mut notes = vec![None; 5];
    notes[0] = Some(ReferenceNote::NoFace);
    assert_eq!(notes_of(&mut film, mara), notes);
}

#[test]
fn a_large_sharp_face_that_looks_at_us_is_first_in_process() {
    in_process(a_large_sharp_face_that_looks_at_us_is_first);
}

#[test]
fn a_large_sharp_face_that_looks_at_us_is_first_over_json_rpc() {
    over_json_rpc(a_large_sharp_face_that_looks_at_us_is_first);
}

/// However good a picture of them it is.
fn somebody_else_is_noted_and_comes_after_the_others(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let stranger = MadeUpFace::new(230, (20, 10), 100);
    let faces = [
        vec![stranger],
        vec![portrait(10)],
        vec![portrait(14)],
        vec![],
    ];

    let (mara, order) = order_of(&mut film, bundles, &faces);

    assert_eq!(order, [1, 2, 0, 3]);
    let unlike = Some(ReferenceNote::UnlikeTheOthers);
    let no_face = Some(ReferenceNote::NoFace);
    assert_eq!(notes_of(&mut film, mara), [unlike, None, None, no_face]);
}

#[test]
fn somebody_else_is_noted_and_comes_after_the_others_in_process() {
    in_process(somebody_else_is_noted_and_comes_after_the_others);
}

#[test]
fn somebody_else_is_noted_and_comes_after_the_others_over_json_rpc() {
    over_json_rpc(somebody_else_is_noted_and_comes_after_the_others);
}

fn holds(crop: Crop, face: &MadeUpFace) -> bool {
    let (x, y) = face.at;
    crop.x <= x
        && crop.y <= y
        && crop.x + crop.width >= x + face.side
        && crop.y + crop.height >= y + face.side
}

/// It changes nothing by itself. The ordinary command applies it, and one undo
/// takes it back.
fn a_suggestion_is_applied_like_any_edit(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    // Mara is on the right, beside somebody.
    let beside = [
        MadeUpFace::new(250, (10, 30), 50),
        MadeUpFace::new(20, (90, 30), 40),
    ];
    let alone = MadeUpFace::new(20, (60, 40), 40);
    let files = [
        still(bundles, "landscape", &[]),
        still(bundles, "beside", &beside),
        still(bundles, "alone", &[alone]),
    ];
    let mara = film.cast("Mara", &files);
    let before = film.snapshot();
    let current = film.characters()[0].references.clone();

    let suggested = film.suggestion_for(mara).1;

    assert_eq!(film.snapshot(), before);
    let assets: Vec<_> = suggested.iter().map(|reference| reference.asset).collect();
    assert_eq!(assets, [2, 1, 0].map(|at: usize| current[at].asset));
    assert!(holds(suggested[0].crop.unwrap(), &alone));
    let crop = suggested[1].crop.unwrap();
    assert!(holds(crop, &beside[1]), "{crop}");
    assert!(crop.x >= 60, "nobody else is in it: {crop}");
    assert_eq!(suggested[2], current[0], "it stays as it was");

    film.set_references(mara, &suggested);

    assert_eq!(film.characters()[0].references, suggested);
    assert_eq!(film.suggestion_for(mara).1, suggested, "it stands");
    let project = film.project;
    film.send(Command::Undo { project });
    assert_eq!(film.characters()[0].references, current);
}

#[test]
fn a_suggestion_is_applied_like_any_edit_in_process() {
    in_process(a_suggestion_is_applied_like_any_edit);
}

#[test]
fn a_suggestion_is_applied_like_any_edit_over_json_rpc() {
    over_json_rpc(a_suggestion_is_applied_like_any_edit);
}
