//! Ticket #264: how a Cue fits its Shots, as the workspace shows it. Every Take
//! is of an imported file, so that its length is known. A picture is a second
//! long, and the Shots follow one another from 0.

mod common;

use std::path::Path;

use common::TestRoot;
use common::sounds::RATE;
use common::timeline_ui::{
    ZOOM, add_audio_track, add_track, at, drag_by, open_project, place_first, r, sound, take_of,
    timeline,
};
use common::ui::UiHarness;
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{ClipId, ClipSource, CueId, ProjectId, ShotId};

/// The Shots "Dawn", "Noon" and "Dusk" of a Scene.
fn three_shots(root: &TestRoot, project: ProjectId) -> [ShotId; 3] {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
    let video = root.import(project, fixtures.join("counter-vp9.webm"));
    let scene = root.create_scene(project, "Cold open").unwrap();
    ["Dawn", "Noon", "Dusk"].map(|name| {
        let shot = root.create_shot(project, Some(scene), name).unwrap();
        take_of(root, project, shot.into(), video, None);
        shot
    })
}

/// The Cue "Narration" over `shots`, with a Take for each of `lengths`, which are
/// in seconds. The last is selected.
fn narration(root: &TestRoot, project: ProjectId, shots: &[ShotId], lengths: &[u32]) -> CueId {
    let cue = root.create_cue(project, "Narration");
    root.apply(Command::SetAnchoredShots {
        project,
        cue,
        shots: shots.to_vec(),
    })
    .unwrap();
    let mut source = None;
    for length in lengths {
        let file = format!("speech-{length}.wav");
        let speech = sound(root, project, &file, length * RATE);
        source = Some(take_of(root, project, cue.into(), speech, source));
    }
    cue
}

/// The three Shots and the Cue over them, with Takes of 1, 3 and 5 seconds and the
/// last one selected, on a seeded Timeline.
fn open_narrated<'a>() -> UiHarness<'a> {
    let mut ui = open_project(|root, project| {
        let shots = three_shots(root, project);
        narration(root, project, &shots, &[1, 3, 5]);
        let track = None;
        root.send(Command::SeedTimeline { project, track }).unwrap();
    });
    ui.click("Cues");
    ui
}

/// Selects the Take of the Cue that is the `index`th it got.
fn select_take(ui: &mut UiHarness, index: usize) {
    let take = ui.engine_project().1.project.cues[0].takes[index].id;
    ui.click("Narration");
    ui.harness
        .get_by_label(&format!("Select Take {take}"))
        .scroll_to_me();
    ui.settle();
    ui.click(&format!("Select Take {take}"));
}

fn labels(ui: &UiHarness, part: &str) -> Vec<String> {
    let nodes = ui.harness.query_all_by_label_contains(part);
    let labels = nodes.filter_map(|node| {
        let node = egui_kittest::kittest::NodeT::accesskit_node(&node);
        node.label()
    });
    labels.collect()
}

/// What the Clip of the Cue, which is the last one, and its row say.
fn both(ui: &UiHarness) -> [String; 2] {
    ["Clip 4:", "Cue “Narration”: "].map(|part| {
        let mut found = labels(ui, part);
        assert_eq!(found.len(), 1, "{part}: {found:?}");
        found.remove(0)
    })
}

fn both_say(ui: &UiHarness, mark: &str) -> bool {
    let mark = mark.to_lowercase();
    let said = both(ui).map(|label| label.to_lowercase());
    said.iter().all(|label| label.contains(&mark))
}

#[test]
fn a_cue_that_does_not_fit_is_marked_until_a_take_that_does_is_selected() {
    let mut ui = open_narrated();
    assert!(both_say(&ui, "Too long by 2.0 s"), "{:?}", both(&ui));

    select_take(&mut ui, 1);
    for label in both(&ui) {
        assert!(!label.contains("Too"), "{label}");
        assert!(!label.contains("not heard"), "{label}");
    }

    select_take(&mut ui, 0);
    assert!(both_say(&ui, "Too short by 2.0 s"), "{:?}", both(&ui));
    assert!(!ui.mentions("retime"));
}

#[test]
fn a_trim_makes_a_cue_fit_and_what_it_leaves_out_is_said() {
    let mut ui = open_narrated();
    ui.click("Zoom out");
    let zoom = ZOOM / 1.5;
    let clip = |ui: &UiHarness| ui.harness.get_by_label_contains("Clip 4:").rect();

    let tail = clip(&ui).right_center() - egui::vec2(2.0, -10.0);
    drag_by(&mut ui, tail, -2.0 * zoom);

    assert!(both_say(&ui, "Last 2.0 s not heard"), "{:?}", both(&ui));
    assert!(!both_say(&ui, "Too long"));

    let cue = ClipId(4);
    let trim = |ui: &UiHarness, out_point| {
        let project = ui.engine_project().0;
        let trim = Command::TrimClip {
            project,
            clip: cue,
            in_point: r(0, 1),
            out_point,
        };
        ui.root.apply(trim).unwrap();
    };
    trim(&ui, r(1, 1));
    ui.wait_until("the shorter Clip", |ui| both_say(ui, "Too short by 2.0 s"));
    assert!(both_say(&ui, "Last 4.0 s not heard"), "that hides nothing");
}

#[test]
fn a_clip_too_narrow_for_words_is_still_marked() {
    let mut ui = open_narrated();
    // To about 2 points a second.
    for _ in 0..10 {
        ui.click("Zoom out");
    }
    let clip = ui.harness.get_by_label_contains("Clip 4:").rect();
    assert!(clip.width() < 12.0, "{clip:?}");

    let warning = ui.harness.ctx.global_style().visuals.warn_fg_color;
    let shapes = ui.harness.output().shapes.iter();
    let marks = shapes.filter(|clipped| {
        matches!(&clipped.shape, egui::Shape::Rect(rect)
            if rect.fill == warning && clip.expand(1.0).contains_rect(rect.rect))
    });
    assert_eq!(marks.count(), 1);
}

#[test]
fn a_selected_clip_of_a_cue_shows_its_shots_and_where_they_end() {
    let mut ui = open_narrated();
    let anchored = |ui: &UiHarness| labels(ui, "Clip 4 is anchored to it");
    assert!(anchored(&ui).is_empty());

    let cue = ui.harness.get_by_label_contains("Clip 4:").rect();
    ui.click_at(cue.left_center() + egui::vec2(30.0, 0.0));

    let shown = anchored(&ui);
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert!(shown[0].starts_with("Clip 1: Dawn"), "{shown:?}");
    assert!(ui.has("The anchored Shots end at 00:00:03:00, with “Dusk”"));

    let shot = ui.harness.get_by_label_contains("Clip 1:").rect();
    ui.click_at(shot.center());
    assert!(anchored(&ui).is_empty());
    assert!(!ui.mentions("The anchored Shots end"));

    // One it is linked with is still its Shot's.
    let project = ui.engine_project().0;
    let (picture, sound) = (ClipId(1), ClipId(4));
    let link = Command::LinkClips {
        project,
        picture,
        sound,
    };
    ui.root.apply(link).unwrap();
    ui.click_at(cue.left_center() + egui::vec2(30.0, 0.0));
    ui.wait_until("the link", |ui| ui.mentions("linked with Clip 1"));
    assert_eq!(anchored(&ui).len(), 3);
}

/// Which is when the user wants to know how long it may be.
#[test]
fn the_end_is_shown_before_the_cue_has_a_take() {
    let mut ui = open_project(|root, project| {
        let shots = three_shots(root, project);
        let cue = narration(root, project, &shots[..2], &[]);
        let track = None;
        root.send(Command::SeedTimeline { project, track }).unwrap();
        let track = add_audio_track(root, project);
        let length = (r(0, 1), r(1, 1));
        place_first(
            root,
            project,
            track,
            ClipSource::following(cue),
            length,
            false,
        );
    });

    let cue = ui.harness.get_by_label_contains("Clip 4:").rect();
    ui.click_at(cue.left_center() + egui::vec2(30.0, 0.0));

    assert!(ui.has("The anchored Shots end at 00:00:02:00, with “Noon”"));
}

#[test]
fn a_cue_is_dragged_from_its_panel_onto_an_audio_track_alone() {
    let mut cue = None;
    let mut ui = open_project(|root, project| {
        cue = Some(narration(root, project, &[], &[3]));
        add_track(root, project);
        add_audio_track(root, project);
    });
    ui.click("Cues");

    let to = at(&ui, "Video 1", 1.0);
    ui.drag_to("Narration", to);
    assert!(timeline(&ui).tracks[0].clips.is_empty());
    assert!(
        ui.mentions("Its sound goes on an audio Track."),
        "it says why"
    );

    let to = at(&ui, "Audio 1", 1.0);
    ui.drag_to("Narration", to);
    let placed = timeline(&ui);
    let [clip] = &placed.tracks[1].clips[..] else {
        panic!("expected one Clip, got {placed:?}");
    };
    assert_eq!(clip.source, ClipSource::following(cue.unwrap()));
    assert_eq!((clip.start, clip.out_point), (r(1, 1), r(3, 1)));
}

#[test]
fn seeding_says_which_cues_it_did_not_place_and_why() {
    let mut ui = open_project(|root, project| {
        let shots = three_shots(root, project);
        narration(root, project, &shots, &[3]);
        root.create_cue(project, "Rain");
        let scene = root.storyboard(project).scenes[0].id;
        let unmade = root.create_shot(project, Some(scene), "Night").unwrap();
        for (name, shots) in [("Music", vec![]), ("Owl", vec![unmade])] {
            let cue = narration(root, project, &shots, &[1]);
            let name = name.to_owned();
            root.apply(Command::RenameCue { project, cue, name })
                .unwrap();
        }
    });

    ui.click("Seed Timeline");

    assert!(ui.mentions(
        "Cues not placed: “Rain” has no Take yet; “Music” is anchored to no Shot; \
         “Owl” starts with “Night”, which isn't on the Timeline."
    ));
    assert_eq!(timeline(&ui).tracks[1].clips.len(), 1);
    ui.click("Dismiss");
}
