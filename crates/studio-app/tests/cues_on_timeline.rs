//! Ticket #262: Cues on the Timeline. A Cue is placed, seeded beside its Shots
//! and said to fit them or not, in process and over JSON-RPC against the real
//! `studio-app --headless`. Every Take is of an imported file, so that its
//! length is known.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::sounds::{RATE, fixture, in_process, over_json_rpc, write};
use common::studio::Studio;
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    Clip, ClipId, ClipSource, CueFit, CueId, Error, FitOfCue, NodeId, Owner, ParamValue,
    PlaybackSource, Rational, ShotId, SoundLayout, TakeId, TrackId, TrackKind, TrackSound,
    UnplacedCue, WhyUnplaced,
};

/// Every picture is a video of a second, with sound.
const VIDEO: &str = "counter-sound.webm";
const AUDIO: TrackKind = TrackKind::Audio(TrackSound::plain(SoundLayout::Stereo));

fn quarters(count: i64) -> Rational {
    Rational::new(count, 4).unwrap()
}

/// A sound that lasts `length` quarters of a second.
fn sound(bundles: &Path, length: usize) -> PathBuf {
    let file = bundles.join(format!("sound-{length}.wav"));
    let samples = vec![0.25; RATE as usize / 4 * length];
    write(&file, SoundLayout::Mono, &samples);
    file
}

/// Gives `owner` a Take of `file` by way of `source`, its Asset source, or a
/// new one.
fn take(film: &mut Film<'_>, owner: Owner, file: &Path, source: Option<NodeId>) -> NodeId {
    film.owner = owner;
    let asset = ParamValue::Asset(film.import(file));
    let source = match source {
        Some(source) => {
            film.set_param(source, "asset", Some(asset));
            source
        }
        None => {
            let source = film.add("asset_source", [("asset", asset)]);
            film.set_output(source);
            source
        }
    };
    assert_eq!(film.run(), RunOutcome::Succeeded);
    source
}

fn selected_take(film: &mut Film<'_>, owner: Owner) -> TakeId {
    let project = film.project;
    match film.send(Command::ListTakes { project, owner }) {
        Reply::Takes { selected, .. } => selected.unwrap(),
        other => panic!("expected Takes, got {other:?}"),
    }
}

fn select(film: &mut Film<'_>, owner: Owner, take: TakeId) {
    let project = film.project;
    film.send(Command::SelectTake {
        project,
        owner,
        take,
    });
}

fn anchor(film: &mut Film<'_>, cue: CueId, shots: &[ShotId]) {
    film.send(Command::SetAnchoredShots {
        project: film.project,
        cue,
        shots: shots.to_vec(),
    });
}

fn add_track(film: &mut Film<'_>, kind: TrackKind) -> TrackId {
    let project = film.project;
    match film.send(Command::AddTrack { project, kind }) {
        Reply::TrackAdded { track, .. } => track,
        other => panic!("expected TrackAdded, got {other:?}"),
    }
}

/// Places `source` from its start for `length`.
fn placing(
    film: &Film<'_>,
    track: TrackId,
    source: ClipSource,
    start: Rational,
    length: Rational,
) -> Command {
    Command::PlaceClip {
        project: film.project,
        track,
        source,
        start,
        in_point: Rational::ZERO,
        out_point: length,
        with_sound: false,
    }
}

fn place(film: &mut Film<'_>, command: Command) -> ClipId {
    match film.in_one_step(command) {
        Reply::ClipPlaced { clip, .. } => clip,
        other => panic!("expected ClipPlaced, got {other:?}"),
    }
}

fn clips(film: &mut Film<'_>) -> Vec<(TrackId, Clip)> {
    let tracks = film.snapshot().project.timeline.tracks;
    let clips = tracks.into_iter().flat_map(|track| {
        let id = track.id;
        track.clips.into_iter().map(move |clip| (id, clip))
    });
    clips.collect()
}

fn clip(film: &mut Film<'_>, id: ClipId) -> (TrackId, Clip) {
    let mut clips = clips(film).into_iter();
    clips.find(|(_, clip)| clip.id == id).unwrap()
}

/// How `cue` fits, which its query and a snapshot say alike.
fn fit(film: &mut Film<'_>, cue: CueId) -> CueFit {
    let project = film.project;
    let Reply::CueFit { fit } = film.send(Command::CueFit { project, cue }) else {
        panic!("expected CueFit");
    };
    let all = film.snapshot().cue_fits;
    assert!(all.contains(&FitOfCue { cue, fit }), "{fit:?} in {all:?}");
    fit
}

/// Two Shots of a Scene, each with a video of a second, and one beside them
/// without a Take.
fn shots(film: &mut Film<'_>) -> [ShotId; 3] {
    let project = film.project;
    let scene = film.send(Command::CreateScene {
        project,
        name: "Harbour".to_owned(),
        index: None,
    });
    let Reply::SceneCreated { scene, .. } = scene else {
        panic!("expected SceneCreated, got {scene:?}");
    };
    let shots = [
        film.shot,
        film.create_shot("Quay"),
        film.create_shot("Aside"),
    ];
    for shot in &shots[..2] {
        film.send(Command::MoveShot {
            project,
            shot: *shot,
            scene: Some(scene),
            index: None,
        });
        take(film, Owner::Shot(*shot), &fixture(VIDEO), None);
    }
    shots
}

fn seeding_places_cues_beside_their_shots(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let project = film.project;
    let [lighthouse, quay, aside] = shots(&mut film);
    let cues = ["Narration", "Rain", "Unmade", "Loose", "Off"];
    let [narration, rain, unmade, loose, off] = cues.map(|name| film.create_cue(name, None));
    anchor(&mut film, narration, &[lighthouse, quay]);
    anchor(&mut film, rain, &[quay]);
    anchor(&mut film, unmade, &[lighthouse]);
    anchor(&mut film, off, &[aside, lighthouse]);
    for (cue, length) in [(narration, 9), (rain, 2), (loose, 1), (off, 1)] {
        take(&mut film, cue.into(), &sound(bundles, length), None);
    }
    let not_placed = CueFit::Unknown {
        why: WhyUnplaced::CueNotPlaced,
    };
    assert_eq!(fit(&mut film, narration), not_placed);

    let seed = Command::SeedTimeline {
        project,
        track: None,
    };
    let seeded = film.in_one_step(seed.clone());

    let Reply::TimelineSeeded {
        placed,
        sounds,
        cues,
        unplaced_cues,
        ..
    } = seeded
    else {
        panic!("expected TimelineSeeded, got {seeded:?}");
    };
    assert_eq!((placed.len(), sounds.len(), cues.len()), (2, 2, 2));
    let because = |cue, why| UnplacedCue { cue, why };
    let off_timeline = WhyUnplaced::ShotNotPlaced { shot: aside };
    let left = [
        because(unmade, WhyUnplaced::NoTake),
        because(loose, WhyUnplaced::NoAnchoredShots),
        because(off, off_timeline),
    ];
    assert_eq!(unplaced_cues, left);
    // The sound of the Shots has the first audio Track, and the narration goes
    // over all of it, on another. The rain has room on neither.
    let (narrated_on, narrated) = clip(&mut film, cues[0]);
    let (rained_on, rained) = clip(&mut film, cues[1]);
    let (shots_heard_on, _) = clip(&mut film, sounds[0]);
    assert_ne!(narrated_on, shots_heard_on);
    assert!(rained_on != shots_heard_on && rained_on != narrated_on);
    let stretch = |clip: &Clip| (clip.start, clip.in_point, clip.out_point, clip.linked);
    let from_start = |start, length| (quarters(start), Rational::ZERO, quarters(length), None);
    assert_eq!(narrated.source, ClipSource::following(narration));
    assert_eq!(stretch(&narrated), from_start(0, 9));
    assert_eq!(rained.source, ClipSource::following(rain));
    assert_eq!(stretch(&rained), from_start(4, 2));

    // Again, there is nothing to place, and it says so of the others.
    let before = film.snapshot();
    let again = film.send(seed);
    let Reply::TimelineSeeded {
        cues,
        unplaced_cues,
        ..
    } = again
    else {
        panic!("expected TimelineSeeded, got {again:?}");
    };
    assert_eq!((cues.len(), &unplaced_cues[..]), (0, &left[..]));
    assert_eq!(film.snapshot(), before);

    fits_by_its_take(&mut film, narration, &narrated, placed[1], bundles);
}

/// `placed` is the Clip of `narration`, which is a quarter of a second longer
/// than its Shots.
fn fits_by_its_take(
    film: &mut Film<'_>,
    narration: CueId,
    placed: &Clip,
    beside: ClipId,
    bundles: &Path,
) {
    let known = |late_by, unheard| CueFit::Known {
        clip: placed.id,
        shot_clip: beside,
        late_by: quarters(late_by),
        unheard: quarters(unheard),
    };
    assert_eq!(fit(film, narration), known(1, 0));
    let owner = Owner::Cue(narration);
    let first = selected_take(film, owner);
    let source = film.snapshot().project.cue(narration).unwrap().graph.nodes[0].id;
    let timeline = film.snapshot().project.timeline;

    take(film, owner, &sound(bundles, 12), Some(source));
    assert_eq!(
        fit(film, narration),
        known(1, 3),
        "the Clip stops before it"
    );
    take(film, owner, &sound(bundles, 3), Some(source));
    assert_eq!(fit(film, narration), known(-5, 0));
    select(film, owner, first);
    assert_eq!(fit(film, narration), known(1, 0));
    assert_eq!(film.snapshot().project.timeline, timeline, "nothing moves");

    // The Shots move and the narration doesn't.
    let project = film.project;
    film.send(Command::MoveClip {
        project,
        clip: beside,
        track: None,
        start: quarters(6),
    });
    assert_eq!(fit(film, narration), known(-1, 0));
    let remove = Command::RemoveClip {
        project,
        clip: beside,
    };
    film.send(remove);
    let shot = film
        .snapshot()
        .project
        .cue(narration)
        .unwrap()
        .anchored_shots[1];
    let why = WhyUnplaced::ShotNotPlaced { shot };
    assert_eq!(fit(film, narration), CueFit::Unknown { why });
}

fn a_cue_is_placed_and_kept_while_it_is(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let project = film.project;
    let rain = film.create_cue("Rain", None);
    let owner = Owner::Cue(rain);
    let source = take(&mut film, owner, &sound(bundles, 4), None);
    let first = selected_take(&mut film, owner);
    take(&mut film, owner, &sound(bundles, 2), Some(source));
    let (pictures, sounds) = (
        add_track(&mut film, TrackKind::Video),
        add_track(&mut film, AUDIO),
    );
    let whole = quarters(4);

    let following = ClipSource::following(rain);
    let on_pictures = placing(&film, pictures, following.clone(), Rational::ZERO, whole);
    let why = film.refusal(on_pictures);
    assert!(matches!(why, Error::TakeIsAudioOnly { .. }), "{why:?}");
    let unmade = ClipSource::following(film.create_cue("Unmade", None));
    let on_pictures = placing(&film, pictures, unmade, Rational::ZERO, whole);
    let why = film.refusal(on_pictures);
    assert!(matches!(why, Error::InvalidArgument { .. }), "{why:?}");
    let missing = ClipSource::following(CueId(99));
    let of_none = placing(&film, sounds, missing, Rational::ZERO, whole);
    assert_eq!(film.refusal(of_none), Error::CueNotFound { cue: CueId(99) });
    let made = film.snapshot().project.cue(rain).unwrap().takes[0].outputs[0].asset;
    let as_asset = ClipSource::Asset { asset: made };
    let as_asset = placing(&film, sounds, as_asset, Rational::ZERO, whole);
    let why = film.refusal(as_asset).to_string();
    assert!(why.contains(&format!("place Cue {rain} instead")), "{why}");

    let on_sounds = placing(&film, sounds, following, Rational::ZERO, whole);
    let id = place(&mut film, on_sounds);
    let pin = |take| Command::PinClip {
        project,
        clip: id,
        take,
    };
    film.in_one_step(pin(Some(first)));
    let pinned = ClipSource::Cue {
        cue: rain,
        pinned_take: Some(first),
        output: None,
    };
    assert_eq!(clip(&mut film, id).1.source, pinned);
    let other = Command::PinClip {
        project,
        clip: id,
        take: Some(TakeId(99)),
    };
    let missing = Error::TakeNotFound {
        owner,
        take: TakeId(99),
    };
    // One that isn't there has no sound either.
    assert_eq!(film.refusal(other), missing);
    let no_shots = CueFit::Unknown {
        why: WhyUnplaced::NoAnchoredShots,
    };
    assert_eq!(fit(&mut film, rain), no_shots);

    let by_itself = PlaybackSource::Cue {
        cue: rain,
        take: Some(first),
    };
    for source in [by_itself, PlaybackSource::Timeline] {
        let play = Command::StartPlayback {
            project,
            source,
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        };
        let playing = film.send(play);
        assert!(
            matches!(playing, Reply::PlaybackStarted { .. }),
            "{playing:?}"
        );
    }

    let delete = Command::DeleteCue { project, cue: rain };
    let in_use = Error::CueInUse {
        cue: rain,
        clip: id,
    };
    assert_eq!(film.refusal(delete), in_use);
    let kept = film.snapshot().project;
    film.send(Command::CloseProject { project });
    let shot = film.shot;
    let bundle = bundles.join("Lighthouse.studio");
    let mut film = Film::reopened(film.studio, &bundle, shot);
    assert_eq!(film.snapshot().project, kept);
    let project = film.project;

    film.in_one_step(Command::RemoveClip { project, clip: id });
    film.in_one_step(Command::DeleteCue { project, cue: rain });
    assert_eq!(film.snapshot().project.cue(rain), None);
}

#[test]
fn seeding_places_cues_beside_their_shots_in_process() {
    in_process(seeding_places_cues_beside_their_shots);
}

#[test]
fn seeding_places_cues_beside_their_shots_over_json_rpc() {
    over_json_rpc(seeding_places_cues_beside_their_shots);
}

#[test]
fn a_cue_is_placed_and_kept_while_it_is_in_process() {
    in_process(a_cue_is_placed_and_kept_while_it_is);
}

#[test]
fn a_cue_is_placed_and_kept_while_it_is_over_json_rpc() {
    over_json_rpc(a_cue_is_placed_and_kept_while_it_is);
}
