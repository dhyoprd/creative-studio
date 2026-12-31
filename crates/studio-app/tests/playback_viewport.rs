//! Ticket #80: playing a Take in the workspace. Selecting a Shot starts
//! playback of its selected Take on the Preview Viewport's registry ring;
//! the keyboard pauses, seeks and steps it without changing the project.
//!
//! The test Provider stamps every frame, so what the registry's ring holds
//! says which Take and frame the viewport is showing.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::blob;
use common::shot::{Shot, yielded};
use common::ui::UiHarness;
use egui::{Key, Shape};
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    EditRate, Format, FrameRequest, FrameStreamId, MediaReader, ParamValue, PixelFormat, ProjectId,
    Rational, ShotId, TakeId,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};

/// The primary Format of the project: small enough to decode quickly.
const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
/// The project's Edit Rate, in frames per second.
const FPS: u32 = 24;
/// The Take's length in seconds, long enough that playback is still going
/// after the test has paused it.
const SECONDS: u32 = 10;
/// How many frames the Take holds.
const FRAMES: u32 = SECONDS * FPS;

/// Creates `<root>/Pilot.studio` with the small Format and Edit Rate.
fn create(root: &TestRoot) -> (ProjectId, PathBuf) {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        })
        .unwrap()
    {
        Reply::Opened {
            project, bundle, ..
        } => (project, bundle),
        other => panic!("expected Opened, got {other:?}"),
    }
}

/// The seed stamped into the first frame of `take`'s media.
fn seed_of(root: &TestRoot, bundle: &Path, project: ProjectId, shot: ShotId, take: TakeId) -> u64 {
    let snapshot = root.snapshot(project);
    let shot = snapshot.project.storyboard.shot(shot).expect("the Shot");
    let take = shot
        .takes
        .iter()
        .find(|candidate| candidate.id == take)
        .expect("the Take");
    let asset = snapshot
        .project
        .assets
        .iter()
        .find(|asset| asset.id == take.outputs[0].asset)
        .expect("the Take's Asset");
    let file = blob(bundle, &asset.blob.to_hex());
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader
        .open(&file, FrameRequest::new(PixelFormat::Nv12))
        .unwrap();
    let first = stream
        .next_frame()
        .unwrap()
        .expect("the Take's first Frame");
    read_stamp(&first).expect("the test Provider's stamp").seed
}

/// The time shown on `stream`'s ring and the stamp of its frame, if the
/// registry holds both.
fn shown_stamp(ui: &UiHarness, stream: FrameStreamId) -> Option<(Rational, Stamp)> {
    let frame = ui.root.previews.read_back(stream)?;
    let stamp = read_stamp(&frame)?;
    Some((frame.pts, stamp))
}

/// The rects of the pictures drawn from textures that studio-render made.
fn pictures(ui: &UiHarness) -> Vec<egui::Rect> {
    fn collect(shape: &Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
            Shape::Mesh(mesh) if matches!(mesh.texture_id, egui::TextureId::User(_)) => {
                out.push(mesh.calc_bounds());
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &ui.harness.output().shapes {
        collect(&clipped.shape, &mut found);
    }
    found
}

#[test]
fn selecting_a_shot_plays_its_take_and_the_keyboard_pauses_seeks_and_steps() {
    let mut ui = UiHarness::open();
    let (project, bundle) = create(&ui.root);
    let shot = Shot::in_project(&ui.root, project);
    let shot_id = shot.shot;
    // Long enough that playback does not end before the test pauses it.
    ui.root
        .apply(Command::SetParam {
            project,
            owner: shot_id.into(),
            node: shot.video,
            name: "duration".to_owned(),
            value: Some(ParamValue::Rational(Rational::whole(i64::from(SECONDS)))),
        })
        .expect("a longer Take");
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);
    let (_, selected) = shot.takes();
    assert_eq!(selected, Some(take), "the Run's Take is selected");
    let seed = seed_of(&ui.root, &bundle, project, shot_id, take);

    // Reopen the bundle in the workspace, as the user who made it would.
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
    let (_, snapshot) = ui.engine_project();
    let revision = snapshot.revision;
    let reopened = snapshot
        .project
        .storyboard
        .shot(shot_id)
        .expect("the Shot reopened");
    assert_eq!(
        reopened.selected_take,
        Some(take),
        "the selected Take persisted"
    );

    // Selecting the Shot starts playback of its selected Take.
    ui.click("Shot");
    ui.click("Lighthouse");
    assert_eq!(ui.harness.state().selection().shot(), Some(shot_id));

    ui.wait_until("the Shot's Take to play", |ui| {
        ui.harness
            .state()
            .playback_stream()
            .is_some_and(|stream| shown_stamp(ui, stream).is_some())
    });
    let stream = ui
        .harness
        .state()
        .playback_stream()
        .expect("the playback stream");
    let (_, stamp) = shown_stamp(&ui, stream).expect("the Take's stamped Frame");
    assert_eq!(stamp.seed, seed, "the Take's seed");
    assert!(
        stamp.frame < FRAMES,
        "frame {} is outside the Take's {FRAMES} frames",
        stamp.frame
    );

    // The viewport draws the playback stream's ring, fitted to the Format.
    ui.harness.run_ok();
    let [picture] = pictures(&ui).try_into().expect("one picture");
    let aspect = picture.width() / picture.height();
    assert!(
        (aspect - WIDTH as f32 / HEIGHT as f32).abs() < 0.01,
        "{picture:?} is not {WIDTH}:{HEIGHT}"
    );

    ui.harness.key_press(Key::Space);
    ui.settle();
    assert_eq!(
        ui.engine_project().1.revision,
        revision,
        "pausing bumps no revision"
    );

    ui.harness.key_press(Key::Home);
    ui.settle();
    ui.wait_until("Home to show the Take's first frame", |ui| {
        shown_stamp(ui, stream).is_some_and(|(pts, stamp)| {
            pts == Rational::ZERO && stamp.seed == seed && stamp.frame == 0
        })
    });
    assert_eq!(
        ui.engine_project().1.revision,
        revision,
        "seeking bumps no revision"
    );

    let one_frame = Rational::new(1, FPS).unwrap();
    ui.harness.key_press(Key::ArrowRight);
    ui.settle();
    ui.wait_until("ArrowRight to step one frame", |ui| {
        shown_stamp(ui, stream)
            .is_some_and(|(pts, stamp)| pts == one_frame && stamp.seed == seed && stamp.frame == 1)
    });
    assert_eq!(
        ui.engine_project().1.revision,
        revision,
        "stepping bumps no revision"
    );

    ui.harness.key_press(Key::Space);
    ui.settle();
    ui.wait_until("Space to resume playback", |ui| {
        shown_stamp(ui, stream).is_some_and(|(pts, stamp)| {
            pts > one_frame && stamp.seed == seed && stamp.frame < FRAMES
        })
    });
    assert_eq!(
        ui.engine_project().1.revision,
        revision,
        "resuming bumps no revision"
    );
}

/// A workspace whose selected Shot's Take, two seconds long, is playing.
fn play_short_take<'a>() -> UiHarness<'a> {
    let mut ui = UiHarness::open();
    let (project, bundle) = create(&ui.root);
    let shot = Shot::in_project(&ui.root, project);
    ui.root
        .apply(Command::SetParam {
            project,
            owner: shot.shot.into(),
            node: shot.video,
            name: "duration".to_owned(),
            value: Some(ParamValue::Rational(Rational::whole(2))),
        })
        .expect("a two second Take");
    shot.run_to_end();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Lighthouse");
    ui.wait_until("the Take to play", |ui| {
        ui.harness.state().playback_stream().is_some()
    });
    ui
}

/// The first position that playback reports, from now on, once `Space` is
/// pressed.
fn position_after_space(ui: &mut UiHarness) -> Rational {
    let events = ui.root.engine.subscribe();
    ui.harness.key_press(Key::Space);
    let mut first = None;
    ui.wait_until("playback to say where it is", |_| {
        first = first.or_else(|| {
            std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
                Event::PlaybackPosition { pts, .. } => Some(pts),
                _ => None,
            })
        });
        first.is_some()
    });
    first.expect("a position")
}

#[test]
fn a_take_that_played_to_its_end_stays_on_screen_and_space_plays_it_again_from_the_start() {
    let mut ui = play_short_take();
    ui.wait_until("the Take to end", |ui| {
        ui.harness.state().playback_stream().is_none()
    });
    assert_eq!(pictures(&ui).len(), 1, "its last frame stays on screen");

    assert_eq!(position_after_space(&mut ui), Rational::ZERO);
}

#[test]
fn space_on_the_last_frame_of_a_paused_take_plays_it_from_the_start() {
    let mut ui = play_short_take();
    ui.wait_until("the Take to end", |ui| {
        ui.harness.state().playback_stream().is_none()
    });
    ui.harness.key_press(Key::End);
    ui.wait_until("the last frame to show, paused", |ui| {
        ui.harness
            .state()
            .playback_stream()
            .and_then(|stream| shown_stamp(ui, stream))
            .is_some_and(|(pts, _)| pts == Rational::new(47, FPS).unwrap())
    });
    ui.settle();

    // Positions are reported a few times a second, so not from exactly 0.
    let position = position_after_space(&mut ui);
    assert!(
        position < Rational::whole(1),
        "it plays on from {position:?}"
    );
}

#[test]
fn selecting_a_shot_shows_its_image_take() {
    let mut ui = UiHarness::open();
    let (project, bundle) = create(&ui.root);
    let shot = Shot::in_project(&ui.root, project);
    // The Shot's one Output Node makes a still instead of the video.
    let remove = Command::RemoveNode {
        project,
        owner: shot.shot.into(),
        node: shot.video,
    };
    ui.root.apply(remove).unwrap();
    let still = ui.root.add_node(project, shot.shot, "text_to_image", []);
    let (from, to) = ((shot.prompt, "text"), (still, "prompt"));
    ui.root.connect(project, shot.shot, from, to);
    ui.root.set_output(project, shot.shot, still);
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);
    let seed = seed_of(&ui.root, &bundle, project, shot.shot, take);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");

    ui.click("Lighthouse");

    ui.wait_until("the still to show", |ui| {
        let stream = ui.harness.state().playback_stream();
        stream
            .and_then(|stream| shown_stamp(ui, stream))
            .is_some_and(|(_, stamp)| stamp == Stamp { seed, frame: 0 })
    });
    ui.harness.run_ok();
    let [picture] = pictures(&ui).try_into().expect("one picture");
    let aspect = picture.width() / picture.height();
    assert!(
        (aspect - WIDTH as f32 / HEIGHT as f32).abs() < 0.01,
        "{picture:?} is not {WIDTH}:{HEIGHT}"
    );
}
