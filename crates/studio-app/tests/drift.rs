//! Ticket #201: whether media kept a Character, on made-up faces. The faces
//! of two people are as far apart as their numbers, and this test Provider
//! says that 0.4 is likely one person and 0.8 surely: 58 numbers apart is
//! about 0.75, and 120 is about 0.09. In process and over JSON-RPC.

mod common;

use std::path::Path;

use common::TestRoot;
use common::faces::{SIZE, clip, portrait, still};
use common::film::Film;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    AssetId, CharacterId, Drift, DriftSource, DriftVerdict, Error, JobState, Likeness, NotScorable,
    ParamValue, Rational, ShotId, Similarity, TakeId,
};
use studio_ml::test_provider::{MadeUpFace, embedding_of};

const RATE: u32 = 24;
const MARA: u8 = 10;
const LEO: u8 = 230;

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.faces = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-faces"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

fn cast(film: &mut Film, dir: &Path, name: &str, person: u8) -> CharacterId {
    let file = still(dir, &format!("portrait-{name}"), &[portrait(person)]);
    film.cast(name, &[file])
}

/// A video that shows a sharp face of each of `people` for half a second.
fn shows(film: &mut Film, dir: &Path, name: &str, people: &[u8]) -> DriftSource {
    let scenes: Vec<_> = people
        .iter()
        .map(|&person| vec![portrait(person)])
        .collect();
    imported(film, dir, name, &scenes)
}

fn imported(film: &mut Film, dir: &Path, name: &str, scenes: &[Vec<MadeUpFace>]) -> DriftSource {
    let asset = film.import(&clip(dir, name, scenes));
    DriftSource::Asset { asset }
}

fn verdict(drift: &Drift) -> DriftVerdict {
    match drift {
        Drift::Scored { verdict, .. } => *verdict,
        other => panic!("expected a score, got {other:?}"),
    }
}

fn likeness(drift: &Drift) -> Likeness {
    match drift {
        Drift::Scored {
            likeness: Some(likeness),
            ..
        } => *likeness,
        other => panic!("expected a likeness, got {other:?}"),
    }
}

/// That `found` is how alike Mara and `person` are, but for rounding.
#[track_caller]
fn assert_as_alike(found: Similarity, person: u8) {
    let expected = embedding_of(MARA).similarity(&embedding_of(person));
    let apart = (found.millionths() - expected.millionths()).abs();
    assert!(apart < 10, "{found:?} is not {expected:?}");
}

fn each_verdict_is_given(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let videos = [
        ("same", 12, DriftVerdict::Holds),
        ("near", MARA + 58, DriftVerdict::Unsure),
        ("far", MARA + 120, DriftVerdict::Drifted),
    ];
    for (name, person, expected) in videos {
        let source = shows(&mut film, bundles, name, &[person, person, person]);
        let drift = &film.drift(source, &[mara])[0];
        assert_eq!(verdict(drift), expected, "{name}: {drift:?}");
        assert_as_alike(likeness(drift).median, person);
    }

    let empty = imported(&mut film, bundles, "empty", &[vec![], vec![]]);
    let not_seen = Drift::Scored {
        verdict: DriftVerdict::NotSeen,
        frames: 2,
        seen_in: 0,
        likeness: None,
    };
    assert_eq!(film.drift(empty, &[mara]), [not_seen]);

    assert!(
        film.jobs()
            .iter()
            .all(|job| job.ran_on.0.starts_with("test/"))
    );
}

#[test]
fn each_verdict_is_given_in_process() {
    in_process(each_verdict_is_given);
}

#[test]
fn each_verdict_is_given_over_json_rpc() {
    over_json_rpc(each_verdict_is_given);
}

fn the_moment_they_were_least_alike_is_told(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let scenes = [
        vec![portrait(MARA)],
        vec![portrait(MARA + 5)],
        vec![],
        vec![portrait(MARA + 120)],
        vec![portrait(MARA)],
    ];
    let source = imported(&mut film, bundles, "changing", &scenes);

    let drift = &film.drift(source, &[mara])[0];

    let Drift::Scored {
        verdict: DriftVerdict::Holds,
        frames: 5,
        seen_in: 4,
        likeness: Some(likeness),
    } = drift
    else {
        panic!("{drift:?}");
    };
    assert_as_alike(likeness.lowest, MARA + 120);
    assert_eq!(likeness.lowest_at, Rational::new(3, 2).unwrap());
    assert_as_alike(likeness.median, MARA + 5);

    // A still is one Frame.
    let asset = film.import(&still(bundles, "still", &[portrait(MARA)]));
    let drift = &film.drift(DriftSource::Asset { asset }, &[mara])[0];
    assert!(
        matches!(
            drift,
            Drift::Scored {
                frames: 1,
                seen_in: 1,
                ..
            }
        ),
        "{drift:?}"
    );
}

#[test]
fn the_moment_they_were_least_alike_is_told_in_process() {
    in_process(the_moment_they_were_least_alike_is_told);
}

#[test]
fn the_moment_they_were_least_alike_is_told_over_json_rpc() {
    over_json_rpc(the_moment_they_were_least_alike_is_told);
}

/// Mara leaves halfway. Leo's face is then the only one there is, and it isn't
/// taken for Mara's.
fn a_face_counts_for_one_character(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let leo = cast(&mut film, bundles, "Leo", LEO);
    let on_the_left = MadeUpFace::new(LEO, (10, 30), 60);
    let on_the_right = MadeUpFace::new(MARA, (90, 40), 50);
    let both = vec![on_the_left, on_the_right];
    let scenes = [both.clone(), both, vec![on_the_left], vec![on_the_left]];
    let source = imported(&mut film, bundles, "leaving", &scenes);

    let drift = film.drift(source, &[mara, leo]);

    let seen_in = |drift: &Drift| match drift {
        Drift::Scored { seen_in, .. } => *seen_in,
        other => panic!("{other:?}"),
    };
    assert_eq!([seen_in(&drift[0]), seen_in(&drift[1])], [2, 4]);
    assert_eq!(verdict(&drift[0]), DriftVerdict::Holds);
    assert_eq!(verdict(&drift[1]), DriftVerdict::Holds);
}

#[test]
fn a_face_counts_for_one_character_in_process() {
    in_process(a_face_counts_for_one_character);
}

#[test]
fn a_face_counts_for_one_character_over_json_rpc() {
    over_json_rpc(a_face_counts_for_one_character);
}

/// Who somebody is, is what their references show on average. One with two
/// faces doesn't count.
fn a_character_is_all_of_their_references(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let couple = [
        MadeUpFace::new(LEO, (10, 30), 50),
        MadeUpFace::new(MARA, (90, 30), 50),
    ];
    let files = [
        still(bundles, "younger", &[portrait(0)]),
        still(bundles, "older", &[portrait(80)]),
        still(bundles, "couple", &couple),
    ];
    let mara = film.cast("Mara", &files);
    let source = shows(&mut film, bundles, "between", &[40]);

    let likeness = likeness(&film.drift(source, &[mara])[0]);

    assert!(likeness.median.cosine() > 0.999, "{likeness:?}");
}

#[test]
fn a_character_is_all_of_their_references_in_process() {
    in_process(a_character_is_all_of_their_references);
}

#[test]
fn a_character_is_all_of_their_references_over_json_rpc() {
    over_json_rpc(a_character_is_all_of_their_references);
}

/// Without anything to go by there is no score, and that is no failure.
fn what_cannot_be_scored_is_told(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let robot = film.cast("Robot", &[still(bundles, "robot", &[])]);
    let nobody = film.create_character("Nobody");
    let source = shows(&mut film, bundles, "mara", &[MARA]);
    let faceless = Drift::NotScorable {
        why: NotScorable::NoFaceInReferences,
    };

    let drift = film.drift(source, &[robot, mara, nobody]);

    assert_eq!(drift[0], faceless);
    assert_eq!(verdict(&drift[1]), DriftVerdict::Holds);
    assert_eq!(drift[2], faceless);
    assert_eq!(film.drift(source, &[nobody]), [faceless]);

    let tone = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../studio-media/tests/fixtures/tone.wav"
    );
    let asset = film.import(Path::new(tone));
    let no_picture = Drift::NotScorable {
        why: NotScorable::NoPicture,
    };
    let sound = DriftSource::Asset { asset };
    assert_eq!(film.drift(sound, &[mara]), [no_picture]);

    let refused = |film: &mut Film, source, characters: &[CharacterId]| {
        let command = film.score(source, characters);
        film.refusal(command)
    };
    for characters in [&[][..], &[mara, mara]] {
        let refused = refused(&mut film, source, characters);
        assert!(
            matches!(refused, Error::InvalidArgument { .. }),
            "{refused}"
        );
    }
    let asset = AssetId(999);
    let missing = refused(&mut film, DriftSource::Asset { asset }, &[mara]);
    assert_eq!(missing, Error::AssetNotFound { asset });
    let (shot, take) = (film.shot, TakeId(999));
    let missing = refused(&mut film, DriftSource::Take { shot, take }, &[mara]);
    assert_eq!(
        missing,
        Error::TakeNotFound {
            owner: shot.into(),
            take
        }
    );
    let shot = ShotId(999);
    let missing = refused(&mut film, DriftSource::Take { shot, take }, &[mara]);
    assert_eq!(missing, Error::ShotNotFound { shot });
    let character = CharacterId(999);
    let missing = refused(&mut film, source, &[character]);
    assert_eq!(missing, Error::CharacterNotFound { character });
}

#[test]
fn what_cannot_be_scored_is_told_in_process() {
    in_process(what_cannot_be_scored_is_told);
}

#[test]
fn what_cannot_be_scored_is_told_over_json_rpc() {
    over_json_rpc(what_cannot_be_scored_is_told);
}

/// However bad a Take is, it stays the selected one, and nothing is run.
fn a_take_is_scored_and_left_alone(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let video = film.import(&clip(bundles, "drifted", &[vec![portrait(MARA + 120)]]));
    let source = film.add("asset_source", [("asset", ParamValue::Asset(video))]);
    film.set_output(source);
    assert!(matches!(film.run(), RunOutcome::Succeeded));
    let (project, shot) = (film.project, film.shot);
    let take = match film.send(Command::ListTakes {
        project,
        owner: shot.into(),
    }) {
        Reply::Takes { takes, .. } => takes[0].id,
        other => panic!("expected Takes, got {other:?}"),
    };
    let before = film.snapshot();

    let drift = film.drift(DriftSource::Take { shot, take }, &[mara]);

    assert_eq!(verdict(&drift[0]), DriftVerdict::Drifted);
    assert_eq!(film.snapshot(), before);
    assert_eq!(film.takes(), 1);
}

#[test]
fn a_take_is_scored_and_left_alone_in_process() {
    in_process(a_take_is_scored_and_left_alone);
}

#[test]
fn a_take_is_scored_and_left_alone_over_json_rpc() {
    over_json_rpc(a_take_is_scored_and_left_alone);
}

/// By what the media and the references are. An edited Character is somebody
/// else.
fn a_score_is_remembered(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = cast(&mut film, bundles, "Mara", MARA);
    let source = shows(&mut film, bundles, "mara", &[MARA, MARA + 2]);
    let first = film.drift(source, &[mara]);
    let jobs = film.jobs();
    assert!(jobs.iter().all(|job| job.state == JobState::Succeeded));

    assert_eq!(film.drift(source, &[mara]), first);
    assert_eq!(film.jobs().len(), jobs.len());

    let other = still(bundles, "other", &[portrait(LEO)]);
    let reference = studio_core::CharacterReference {
        asset: film.import(&other),
        crop: None,
    };
    film.set_references(mara, &[reference]);
    let edited = film.drift(source, &[mara]);
    assert_eq!(verdict(&edited[0]), DriftVerdict::Drifted);
    assert!(film.jobs().len() > jobs.len());
}

#[test]
fn a_score_is_remembered_in_process() {
    in_process(a_score_is_remembered);
}

#[test]
fn a_score_is_remembered_over_json_rpc() {
    over_json_rpc(a_score_is_remembered);
}

#[test]
fn a_score_outlives_the_engine() {
    let faces = |config: &mut studio_app::AppConfig| config.providers.test_provider.faces = true;
    let root = TestRoot::with_config(faces);
    let bundles = root.bundles().to_owned();
    let mut studio = InProcess::new(&root.engine);
    let mut film = Film::new(&mut studio, &bundles, RATE, SIZE);
    let mara = cast(&mut film, &bundles, "Mara", MARA);
    let source = shows(&mut film, &bundles, "mara", &[MARA]);
    let first = film.drift(source, &[mara]);
    let (jobs, shot) = (film.jobs().len(), film.shot);
    drop(studio);

    let root = root.restart_with(faces);
    let path = bundles.join("Lighthouse.studio");
    let mut studio = InProcess::new(&root.engine);
    let mut film = Film::reopened(&mut studio, &path, shot);

    assert_eq!(film.drift(source, &[mara]), first);
    assert_eq!(film.jobs().len(), jobs);
}
