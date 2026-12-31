//! Ticket #263: the Cues panel. Cues are made, ordered, anchored and Run from
//! the workspace, and what was done is read back from the engine, never from
//! what the panel shows.

mod common;

use std::time::Duration;

use common::TestRoot;
use common::graph_ui::{header, input_pin, output_pin};
use common::shot::Shot;
use common::ui::{PANELS, UiHarness};
use egui::{Key, Role};
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{Cue, NodeId, ParamValue, ProjectId, RoutingPolicy, TakeId, Usd};
use studio_ui::Selection;

/// Opens a project in the workspace after `setup` has built it through the
/// engine, with the Cues panel in front of the Storyboard.
fn open_cues<'a>(setup: impl FnOnce(&TestRoot, ProjectId)) -> UiHarness<'a> {
    open_cues_at(Duration::ZERO, setup)
}

/// The same, where a Job takes `latency`.
fn open_cues_at<'a>(latency: Duration, setup: impl FnOnce(&TestRoot, ProjectId)) -> UiHarness<'a> {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.latency = latency;
    });
    let mut ui = UiHarness::restored_in(root, None);
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Shot");
    ui.click("Cues");
    ui
}

/// The Cues "Cue 1" to "Cue 30", which is more than fit.
fn thirty(root: &TestRoot, project: ProjectId) {
    for index in 1..=30 {
        root.create_cue(project, &format!("Cue {index}"));
    }
}

/// The Cues "Narration", "Music" and "Rain".
fn three(root: &TestRoot, project: ProjectId) {
    for name in ["Narration", "Music", "Rain"] {
        root.create_cue(project, name);
    }
}

fn cues(ui: &UiHarness) -> Vec<Cue> {
    ui.engine_project().1.project.cues
}

fn names(ui: &UiHarness) -> Vec<String> {
    cues(ui).into_iter().map(|cue| cue.name).collect()
}

/// Presses `key` on whatever has the keyboard.
fn press(ui: &mut UiHarness, key: Key) {
    ui.harness.key_press(key);
    ui.settle();
}

/// Moves the keyboard on until it is at what is labelled `label`.
fn tab_to(ui: &mut UiHarness, label: &str) {
    for _ in 0..80 {
        if ui.focused().is_some_and(|(name, _)| name == label) {
            return;
        }
        press(ui, Key::Tab);
    }
    panic!("the keyboard never got to {label:?}");
}

#[test]
fn an_empty_panel_says_what_a_cue_is_and_makes_one() {
    let mut ui = open_cues(|_, _| {});
    assert!(ui.has("No Cues yet"));
    assert!(ui.mentions("audio that belongs to no single Shot, such as Narration or music"));

    ui.click("Add Cue");
    ui.click("Add Cue");

    assert_eq!(names(&ui), ["Cue 1", "Cue 2"]);
    assert!(!ui.has("No Cues yet"));
    assert!(ui.has("Cue “Cue 1”: No Takes, Anchored to no Shot"));

    ui.click("Delete Cue “Cue 1”");
    ui.click("Add Cue");
    assert_eq!(names(&ui), ["Cue 2", "Cue 3"], "no two of one name");
}

#[test]
fn a_cue_is_renamed_and_deleted_where_it_stands_and_undone() {
    let mut ui = open_cues(three);

    ui.click("Rename Cue “Music”");
    ui.type_text(Role::TextInput, "Score");
    press(&mut ui, Key::Enter);
    assert_eq!(names(&ui), ["Narration", "Score", "Rain"]);

    ui.click("Delete Cue “Narration”");
    assert_eq!(names(&ui), ["Score", "Rain"]);

    ui.menu("History", "Undo");
    assert_eq!(names(&ui), ["Narration", "Score", "Rain"]);
}

#[test]
fn a_cue_is_dragged_among_the_others_or_moved_by_its_menu() {
    let mut ui = open_cues(three);
    let top = |ui: &UiHarness, name: &str| ui.rect(name).center().y;

    let past = ui.rect("Rain").center() + egui::vec2(0.0, 30.0);
    ui.drag_to("Narration", past);
    assert_eq!(names(&ui), ["Music", "Rain", "Narration"]);
    assert!(top(&ui, "Rain") < top(&ui, "Narration"));

    let revision = ui.engine_project().1.revision;
    let same = ui.rect("Music").center() + egui::vec2(0.0, 20.0);
    ui.drag_to("Music", same);
    assert_eq!(ui.engine_project().1.revision, revision, "it stays there");

    ui.click("Move Cue “Music”");
    assert!(!ui.is_enabled("Up"), "it is the first");
    ui.click("Down");
    assert_eq!(names(&ui), ["Rain", "Music", "Narration"]);
}

#[test]
fn a_cue_is_dragged_in_a_list_that_is_scrolled() {
    let mut ui = open_cues(thirty);
    ui.harness.get_by_label("Cue 30").scroll_to_me();
    ui.settle();
    ui.harness.run_steps(8);

    let above = ui.rect("Cue 28").center() - egui::vec2(0.0, 12.0);
    ui.drag_to("Cue 30", above);

    let names = names(&ui);
    assert_eq!(names[26..], ["Cue 27", "Cue 30", "Cue 28", "Cue 29"]);
}

#[test]
fn a_cue_is_anchored_to_the_shots_that_are_ticked() {
    let mut ui = open_cues(|root, project| {
        three(root, project);
        let scene = root.create_scene(project, "Cold open").unwrap();
        for name in ["Dawn", "Dusk"] {
            root.create_shot(project, Some(scene), name).unwrap();
        }
        root.create_shot(project, None, "Spare").unwrap();
    });
    let anchored = |ui: &UiHarness| {
        let project = ui.engine_project().1.project;
        let shots = project.cues[0].anchored_shots.iter();
        shots
            .map(|&shot| project.storyboard.shot(shot).unwrap().name.clone())
            .collect::<Vec<_>>()
    };

    ui.click("Shots of Cue “Narration”");
    ui.click("Anchor to unplaced “Spare”");
    ui.click("Anchor to “Dawn” of “Cold open”");
    assert_eq!(anchored(&ui), ["Dawn", "Spare"], "as in the Storyboard");
    ui.click("Anchor to “Dusk” of “Cold open”");
    ui.click("Anchor to “Dawn” of “Cold open”");
    assert_eq!(anchored(&ui), ["Dusk", "Spare"]);

    press(&mut ui, Key::Escape);
    assert!(ui.has("Anchored to “Dusk”, “Spare”"));
}

/// It starts with the first and ends with the last, so their order is its own.
#[test]
fn the_order_a_cue_has_its_shots_in_is_shown_and_kept() {
    let mut ui = open_cues(|root, project| {
        let shots = ["Dawn", "Noon", "Dusk"];
        let shots = shots.map(|name| root.create_shot(project, None, name).unwrap());
        let cue = root.create_cue(project, "Narration");
        let shots = vec![shots[2], shots[0]];
        root.apply(Command::SetAnchoredShots {
            project,
            cue,
            shots,
        })
        .unwrap();
    });
    assert!(ui.has("Anchored to “Dusk”, “Dawn”"));

    ui.click("Shots of Cue “Narration”");
    ui.click("Anchor to unplaced “Noon”");
    press(&mut ui, Key::Escape);
    assert!(ui.has("Anchored to “Noon”, “Dusk”, “Dawn”"));
}

#[test]
fn everything_is_done_by_keyboard_too() {
    let mut ui = open_cues(|root, project| {
        root.create_shot(project, None, "Dawn").unwrap();
    });

    for _ in 0..2 {
        tab_to(&mut ui, "Add Cue");
        press(&mut ui, Key::Enter);
    }
    assert_eq!(names(&ui), ["Cue 1", "Cue 2"]);

    tab_to(&mut ui, "Rename Cue “Cue 2”");
    press(&mut ui, Key::Enter);
    ui.type_text(Role::TextInput, "Music");
    press(&mut ui, Key::Enter);
    assert_eq!(names(&ui), ["Cue 1", "Music"]);

    tab_to(&mut ui, "Move Cue “Music”");
    press(&mut ui, Key::Enter);
    tab_to(&mut ui, "Up");
    press(&mut ui, Key::Enter);
    assert_eq!(names(&ui), ["Music", "Cue 1"]);
    let (focused, _) = ui.focused().unwrap();
    assert_eq!(focused, "Move Cue “Music”", "for the next step");

    tab_to(&mut ui, "Shots of Cue “Music”");
    press(&mut ui, Key::Enter);
    tab_to(&mut ui, "Anchor to unplaced “Dawn”");
    press(&mut ui, Key::Space);
    press(&mut ui, Key::Escape);
    assert_eq!(cues(&ui)[0].anchored_shots.len(), 1);

    tab_to(&mut ui, "Cue “Music”: No Takes, Anchored to “Dawn”");
    press(&mut ui, Key::Enter);
    let music = cues(&ui)[0].id;
    assert_eq!(ui.harness.state().selection(), Selection::Cue(music));

    tab_to(&mut ui, "Delete Cue “Music”");
    press(&mut ui, Key::Enter);
    assert_eq!(names(&ui), ["Cue 1"]);
    assert_eq!(ui.harness.state().selection(), Selection::Nothing);
}

/// From nothing to a selected Take, by the mouse and the keyboard alone.
#[test]
fn a_cue_is_made_run_and_heard_from_the_workspace() {
    let mut ui = open_cues(|root, project| {
        root.create_shot(project, None, "Dawn").unwrap();
    });
    ui.click("Add Cue");
    ui.click("Cue 1");
    let cue = cues(&ui)[0].id;
    assert_eq!(ui.harness.state().selection(), Selection::Cue(cue));
    assert!(ui.has("Cue “Cue 1”"), "the Node Graph says whose it is");
    assert!(ui.has("No Takes yet: Run the Cue to make one"));

    for node_type in ["Prompt", "Sound effect"] {
        ui.click("Add Node");
        ui.click(node_type);
        ui.harness.run_steps(5);
        ui.settle();
    }
    ui.drag_between(output_pin(&ui, "text", 0), input_pin(&ui, "prompt", 0));
    let sound = header(&ui, "Sound effect #2");
    ui.click_at(sound);
    let (owner, node) = (cue.into(), NodeId(2));
    let selected = ui.harness.state().selection();
    assert_eq!(selected, Selection::Node { owner, node });
    ui.click("Output Node");
    let prompt = header(&ui, "Prompt #1");
    ui.click_at(prompt);
    let field = ui.harness.get_by_label("Param text");
    field.focus();
    field.type_text("Rain on a tin roof");
    ui.settle();
    ui.click("Cue 1");
    let graph = &cues(&ui)[0].graph;
    let text = graph.node(NodeId(1)).unwrap().params.get("text");
    let typed = ParamValue::Text("Rain on a tin roof".to_owned());
    assert_eq!(text, Some(&typed));

    ui.click("Run");
    ui.settle();
    ui.wait_until("the first Take", |ui| cues(ui)[0].takes.len() == 1);
    ui.click_at(sound);
    ui.click("Re-roll");
    ui.click("Run");
    ui.wait_until("the second Take", |ui| cues(ui)[0].takes.len() == 2);
    assert_eq!(cues(&ui)[0].selected_take, Some(TakeId(2)));

    ui.click("Cue 1");
    ui.click("Select Take 1");
    assert_eq!(cues(&ui)[0].selected_take, Some(TakeId(1)));
    assert!(ui.has("2 Takes, one selected"));
    ui.click("Play Take 1");
    assert!(ui.has("Waveform of Take 1 of “Cue 1”"));

    ui.click("Jobs");
    let jobs: Vec<_> = ui
        .harness
        .query_all_by_label_contains("Go to Cue “Cue 1” of Job")
        .collect();
    assert_eq!(jobs.len(), 2);

    ui.click("Storyboard");
    ui.click("Dawn");
    assert!(ui.has("Shot “Dawn”"));
    assert!(ui.has("No Takes yet: Run the Shot to make one"));
    ui.harness
        .get_all_by_label_contains("Go to Cue “Cue 1” of Job")
        .next()
        .unwrap()
        .click();
    ui.settle();
    assert_eq!(ui.harness.state().selection().owner(), Some(owner));
}

/// The dialog that asks before a Run, and what the Shot beside it says then.
#[test]
fn a_run_of_a_cue_is_asked_about_and_told_of_by_its_name() {
    let mut ui = open_cues_at(Duration::from_mins(1), |root, project| {
        root.create_shot(project, None, "Dawn").unwrap();
        let cue = root.create_cue(project, "Narration");
        let text = ParamValue::Text("Rain".to_owned());
        let prompt = root.add_node(project, cue, "prompt", [("text", text)]);
        let sound = root.add_node(project, cue, "sound_effect", []);
        root.connect(project, cue, (prompt, "text"), (sound, "prompt"));
        root.set_output(project, cue, sound);
        let policy = RoutingPolicy {
            confirm_threshold: Usd::ZERO,
            ..RoutingPolicy::default()
        };
        let policy = Command::SetRoutingPolicy { project, policy };
        root.apply(policy).unwrap();
    });
    ui.click("Narration");
    ui.click("Run");

    assert!(ui.has("Run Cue “Narration”?"));
    assert!(cues(&ui)[0].takes.is_empty());

    // As long as it takes to read.
    ui.harness.run_steps(4);
    ui.click("Run for $0.01");
    ui.click("Storyboard");
    ui.click("Dawn");
    ui.wait_until("the Run", |ui| ui.has("Cue “Narration” is running"));

    ui.click("Cues");
    ui.click("Narration");
    ui.click("Cancel");
    ui.wait_until("its end", |ui| ui.has("Run cancelled"));
}

#[test]
fn what_a_cue_does_not_have_is_absent_or_says_why_in_every_panel() {
    let mut ui = open_cues(|root, project| {
        Shot::in_project(root, project);
        let cue = root.create_cue(project, "Narration");
        // As another client may have it.
        root.add_node(project, cue, "set_source", []);
    });

    ui.click("Narration");
    ui.harness.run_ok();
    ui.click("Add Node");
    assert!(ui.has("Sound effect"));
    assert!(!ui.has("Set source"), "it reads a Set");
    press(&mut ui, Key::Escape);
    let source = header(&ui, "Set source #1");
    ui.click_at(source);
    assert!(ui.mentions("A Cue has no Set"));

    for selected in ["Narration", "Set source #1"] {
        if selected == "Narration" {
            ui.click("Cues");
            ui.click(selected);
        }
        for preset in ["Story", "Shot", "Edit"] {
            ui.click(preset);
            for panel in PANELS {
                ui.click(panel);
            }
        }
        ui.click("Shot");
        ui.click("Set Viewport");
        assert!(ui.has("A Cue has no Set"));
        ui.click("Node Graph");
        let source = header(&ui, "Set source #1");
        ui.click_at(source);
    }
}

/// Tab is not the only way about: what it passes stays in sight.
#[test]
fn the_keyboard_reaches_the_last_of_many_cues() {
    let mut ui = open_cues(thirty);

    ui.harness.get_by_label("Move Cue “Cue 30”").focus();
    ui.settle();
    press(&mut ui, Key::Tab);
    ui.harness.run_steps(8);

    let (name, at) = ui.focused().unwrap();
    assert_eq!(name, "Shots of Cue “Cue 30”");
    assert!(ui.harness.ctx.content_rect().contains_rect(at));
}
