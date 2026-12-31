//! The Storyboard panel of the desktop workspace (#74): every gesture is
//! driven through the headless UI, and its result is read back from the
//! engine through the API snapshot, never from what the panel shows.

mod common;

use common::TestRoot;
use common::shot::{Shot, yielded};
use common::ui::UiHarness;
use egui::{Key, Pos2, Role};
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{ClipSource, ProjectId, Rational, Storyboard, TrackKind};
use studio_ui::Selection;

/// Opens a project in the workspace after `setup` has built it through the
/// engine, as a project the user made earlier.
fn open_project(ui: &mut UiHarness, setup: impl FnOnce(&TestRoot, ProjectId)) -> ProjectId {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(
        ui.has("Scenes"),
        "the project did not show; the engine has {:?} open, asked {:?}",
        ui.open_projects(),
        ui.dialogs.asked()
    );
    ui.engine_project().0
}

/// The Scenes, each with its Shots, by name, then the unplaced Shots.
fn outline(storyboard: &Storyboard) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let scenes = storyboard
        .scenes
        .iter()
        .map(|scene| {
            let shots = scene.shots.iter().map(|s| s.name.clone()).collect();
            (scene.name.clone(), shots)
        })
        .collect();
    let unplaced = storyboard.unplaced.iter().map(|s| s.name.clone()).collect();
    (scenes, unplaced)
}

fn scene(name: &str, shots: &[&str]) -> (String, Vec<String>) {
    (
        name.to_owned(),
        shots.iter().map(|shot| (*shot).to_owned()).collect(),
    )
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// The Storyboard the engine holds.
fn engine_outline(ui: &UiHarness) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    outline(&ui.engine_project().1.project.storyboard)
}

/// A Scene "Cold open" with Shots "Dawn" and "Dusk", a Scene "The door" with
/// "Knock", and an unplaced Shot "Spare".
fn planned(root: &TestRoot, project: ProjectId) {
    let open = root.create_scene(project, "Cold open").unwrap();
    let door = root.create_scene(project, "The door").unwrap();
    root.create_shot(project, Some(open), "Dawn").unwrap();
    root.create_shot(project, Some(open), "Dusk").unwrap();
    root.create_shot(project, Some(door), "Knock").unwrap();
    root.create_shot(project, None, "Spare").unwrap();
}

/// Just above the middle of the widget labelled `label`.
fn above(ui: &UiHarness, label: &str) -> Pos2 {
    ui.rect(label).center() - egui::vec2(0.0, 4.0)
}

/// Below the middle of the row whose name is `label`. A Shot's name is in the
/// upper half of its row.
fn below(ui: &UiHarness, label: &str) -> Pos2 {
    ui.rect(label).center() + egui::vec2(0.0, 12.0)
}

#[test]
fn it_shows_ordered_scenes_with_their_shots_and_an_unplaced_area() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    let y = |label: &str| ui.rect(label).center().y;
    let in_order = [
        "Cold open",
        "Dawn",
        "Dusk",
        "The door",
        "Knock",
        "Unplaced",
        "Spare",
    ];
    for pair in in_order.windows(2) {
        assert!(
            y(pair[0]) < y(pair[1]),
            "{} should be above {}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn a_shot_shows_how_many_takes_it_has_and_whether_one_is_selected() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        root.create_shot(project, None, "Empty").unwrap();
        let shot = Shot::in_project(root, project);
        yielded(&shot.run_to_end().1);
        yielded(&shot.run_to_end().1);
    });

    assert!(ui.has("No Takes"));
    // Both Runs hit the same inputs, so the second selected the first Take.
    let (takes, selected) = {
        let (project, snapshot) = ui.engine_project();
        let shot = snapshot
            .project
            .storyboard
            .unplaced
            .iter()
            .find(|shot| shot.name == "Lighthouse")
            .unwrap();
        let _ = project;
        (shot.takes.len(), shot.selected_take.is_some())
    };
    assert!(selected);
    assert!(
        ui.has(&format!(
            "{takes} Take{}, one selected",
            if takes == 1 { "" } else { "s" }
        )),
        "takes: {takes}"
    );
}

/// At the size the window opens in, where the panel is at its narrowest.
#[test]
fn a_shots_name_its_takes_and_its_buttons_stand_clear_of_each_other() {
    let long = "The lighthouse keeper climbs the stairs one last time";
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        let shot = Shot::in_project(root, project);
        yielded(&shot.run_to_end().1);
        root.create_shot(project, None, long).unwrap();
        root.create_scene(project, long).unwrap();
    });
    ui.click("Shot");
    let shots = ui.engine_project().1.project.storyboard.unplaced;
    let first = shots[0].name.clone();
    ui.click(&first);

    for (name, takes) in [(first.as_str(), "1 Take, one selected"), (long, "No Takes")] {
        let written = [ui.painted_at(name), ui.painted_at(takes)].concat();
        let buttons = ["Rename", "Delete"].map(|act| ui.rect(&format!("{act} Shot “{name}”")));
        // The Scene has the long name too, and the first Shot's name is in
        // the header of its Node Graph as well, but not by itself.
        let row = buttons[0].y_range();
        let of_row: Vec<_> = written
            .into_iter()
            .filter(|text| row.expand(12.0).contains(text.center().y))
            .chain(buttons)
            .collect();
        assert_eq!(of_row.len(), 4, "{name}: {of_row:?}");
        for (i, one) in of_row.iter().enumerate() {
            for other in &of_row[i + 1..] {
                let both = one.intersect(*other);
                assert!(!both.is_positive(), "{name}: {one:?} and {other:?}");
            }
        }
    }
    let scene = ui.rect(&format!("Add Shot to Scene “{long}”"));
    let names = ui.painted_at(long);
    let beside = names
        .iter()
        .filter(|name| scene.y_range().contains(name.center().y));
    assert_eq!(beside.clone().count(), 1);
    assert!(beside.clone().all(|name| name.right() <= scene.left()));
    // Cut off or not, a screen reader has the whole of both names.
    assert_eq!(ui.harness.query_all_by_label(long).count(), 2);
}

/// Seen in a very low window: "Delete Shot" was half below its edge.
#[test]
fn what_the_keyboard_reaches_is_scrolled_into_sight() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);
    ui.harness.set_size(egui::vec2(1280.0, 260.0));
    ui.settle();
    let last = "Delete Shot “Spare”";
    assert!(!ui.harness.ctx.content_rect().contains_rect(ui.rect(last)));

    for _ in 0..80 {
        ui.harness.key_press(Key::Tab);
        ui.settle();
        // It moves there.
        ui.harness.run_steps(8);
        if let Some((name, at)) = ui.focused()
            && name == last
        {
            let screen = ui.harness.ctx.content_rect();
            assert!(screen.contains_rect(at), "{at:?}");
            return;
        }
    }
    panic!("the keyboard never got there");
}

#[test]
fn scenes_and_shots_are_created_from_the_panel() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |_, _| {});

    ui.click("Add Scene");
    ui.click("Add Scene");
    ui.click("Add Shot to Scene “Scene 2”");
    ui.click("Add unplaced Shot");

    assert_eq!(
        engine_outline(&ui),
        (
            vec![scene("Scene 1", &[]), scene("Scene 2", &["Shot 1"])],
            names(&["Shot 1"])
        )
    );
}

#[test]
fn a_scene_and_a_shot_are_renamed_in_place() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    ui.click("Rename Scene “The door”");
    ui.type_text(Role::TextInput, "Act two");
    ui.harness.key_press(Key::Enter);
    ui.settle();
    ui.click("Rename Shot “Knock”");
    ui.type_text(Role::TextInput, "Rap");
    ui.harness.key_press(Key::Enter);
    ui.settle();

    let (scenes, _) = engine_outline(&ui);
    assert_eq!(scenes[1], scene("Act two", &["Rap"]));
}

#[test]
fn escape_abandons_a_rename() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    ui.click("Rename Scene “The door”");
    ui.type_text(Role::TextInput, "Act two");
    ui.harness.key_press(Key::Escape);
    ui.settle();

    assert_eq!(engine_outline(&ui).0[1].0, "The door");
    assert!(ui.has("The door"));
}

#[test]
fn a_scene_is_reordered_by_dragging_it() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    let target = above(&ui, "Cold open");
    ui.drag_to("The door", target);

    let (scenes, _) = engine_outline(&ui);
    assert_eq!(
        scenes,
        [
            scene("The door", &["Knock"]),
            scene("Cold open", &["Dawn", "Dusk"])
        ]
    );
}

#[test]
fn a_shot_is_reordered_within_its_scene_by_dragging_it() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    let target = above(&ui, "Dawn");
    ui.drag_to("Dusk", target);

    assert_eq!(
        engine_outline(&ui).0[0],
        scene("Cold open", &["Dusk", "Dawn"])
    );
}

#[test]
fn a_shot_moves_to_another_scene_at_the_place_it_is_dropped() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    let target = below(&ui, "Dawn");
    ui.drag_to("Knock", target);

    assert_eq!(
        engine_outline(&ui).0,
        [
            scene("Cold open", &["Dawn", "Knock", "Dusk"]),
            scene("The door", &[])
        ]
    );
}

#[test]
fn a_shot_dropped_on_an_empty_scene_goes_into_it() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        root.create_scene(project, "Empty").unwrap();
        let full = root.create_scene(project, "Full").unwrap();
        root.create_shot(project, Some(full), "Dawn").unwrap();
    });

    let target = ui.rect("No Shots yet").center();
    ui.drag_to("Dawn", target);

    assert_eq!(
        engine_outline(&ui).0,
        [scene("Empty", &["Dawn"]), scene("Full", &[])]
    );
}

#[test]
fn a_shot_moves_to_the_unplaced_area_and_back_into_a_scene() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    let unplaced = below(&ui, "Spare");
    ui.drag_to("Knock", unplaced);
    assert_eq!(
        engine_outline(&ui),
        (
            vec![
                scene("Cold open", &["Dawn", "Dusk"]),
                scene("The door", &[])
            ],
            names(&["Spare", "Knock"])
        )
    );

    let scene_row = above(&ui, "Dusk");
    ui.drag_to("Spare", scene_row);
    assert_eq!(
        engine_outline(&ui),
        (
            vec![
                scene("Cold open", &["Dawn", "Spare", "Dusk"]),
                scene("The door", &[])
            ],
            names(&["Knock"])
        )
    );
}

#[test]
fn a_drop_that_changes_nothing_sends_nothing() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);
    let revision = ui.engine_project().1.revision;

    let target = below(&ui, "Dusk");
    ui.drag_to("Dusk", target);

    assert_eq!(ui.engine_project().1.revision, revision);
}

#[test]
fn scenes_and_shots_are_deleted_and_a_scene_takes_its_shots_with_it() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    ui.click("Delete Shot “Dusk”");
    ui.click("Delete Scene “The door”");
    ui.click("Delete Shot “Spare”");

    assert_eq!(
        engine_outline(&ui),
        (vec![scene("Cold open", &["Dawn"])], Vec::new())
    );
}

#[test]
fn a_shot_a_clip_uses_is_not_deleted_and_the_message_names_the_clip() {
    let mut ui = UiHarness::open();
    let mut clip = None;
    open_project(&mut ui, |root, project| {
        let scene = root.create_scene(project, "Cold open").unwrap();
        let shot = root.create_shot(project, Some(scene), "Dawn").unwrap();
        let studio_core::api::Reply::TrackAdded { track, .. } = root
            .send(Command::AddTrack {
                project,
                kind: TrackKind::Video,
            })
            .unwrap()
        else {
            panic!("expected TrackAdded");
        };
        let studio_core::api::Reply::ClipPlaced { clip: placed, .. } = root
            .send(Command::PlaceClip {
                project,
                track,
                source: ClipSource::Shot {
                    shot,
                    pinned_take: None,
                    output: None,
                },
                start: Rational::ZERO,
                in_point: Rational::ZERO,
                out_point: Rational::whole(1),
                with_sound: false,
            })
            .unwrap()
        else {
            panic!("expected ClipPlaced");
        };
        clip = Some(placed);
    });
    let before = ui.engine_project().1;

    ui.click("Delete Shot “Dawn”");

    assert_eq!(ui.engine_project().1, before, "nothing was deleted");
    let clip = clip.unwrap();
    assert!(
        ui.mentions(&format!("Clip {clip} on the Timeline uses Shot “Dawn”")),
        "the message names the Clip and the Shot"
    );
}

#[test]
fn the_script_is_shown_and_edited() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "A lighthouse at dusk.");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let script = ui.harness.get_by_role(Role::MultilineTextInput);
    assert_eq!(script.value().as_deref(), Some("A lighthouse at dusk."));

    ui.type_text(Role::MultilineTextInput, " A boat appears.");
    // Leaving the text box commits it.
    ui.click("Scenes");

    assert_eq!(
        ui.engine_project().1.project.script,
        "A lighthouse at dusk. A boat appears."
    );
}

#[test]
fn undo_and_redo_work_from_the_keyboard_and_from_the_menu() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |_, _| {});
    ui.click("Add Scene");
    ui.click("Add Scene");

    ui.command(Key::Z);
    assert_eq!(engine_outline(&ui).0.len(), 1);
    ui.command_shift(Key::Z);
    assert_eq!(engine_outline(&ui).0.len(), 2);
    ui.menu("History", "Undo");
    assert_eq!(engine_outline(&ui).0.len(), 1);
    ui.menu("History", "Redo");
    assert_eq!(engine_outline(&ui).0.len(), 2);
}

#[test]
fn undo_with_nothing_to_undo_says_so() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |_, _| {});

    ui.command(Key::Z);

    assert!(ui.mentions("nothing to undo"));
}

#[test]
fn layout_and_selection_changes_are_never_undone() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);
    ui.click("Add Scene");
    ui.click("Dawn");
    ui.click("Edit");
    let layout = ui.headers();
    assert!(matches!(ui.harness.state().selection(), Selection::Shot(_)));
    let selected = ui.harness.state().selection();

    ui.command(Key::Z);

    assert_eq!(
        engine_outline(&ui).0.len(),
        2,
        "the Scene added before is undone"
    );
    assert_eq!(ui.harness.state().selection(), selected);
    assert_eq!(ui.headers(), layout);
    // And with nothing of the project's left to undo, they are still there.
    ui.command(Key::Z);
    assert_eq!(ui.harness.state().selection(), selected);
    assert_eq!(ui.headers(), layout);
}

#[test]
fn one_selection_is_shared_and_a_click_moves_it() {
    let mut ui = UiHarness::open();
    let project = open_project(&mut ui, planned);
    let storyboard = ui.root.storyboard(project);
    let (door, knock) = (storyboard.scenes[1].id, storyboard.scenes[1].shots[0].id);
    assert_eq!(ui.harness.state().selection(), Selection::Nothing);

    ui.click("The door");
    assert_eq!(ui.harness.state().selection(), Selection::Scene(door));
    ui.click("Knock");
    assert_eq!(ui.harness.state().selection(), Selection::Shot(knock));
}

#[test]
fn a_selection_whose_target_is_deleted_clears() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);
    ui.click("Knock");

    ui.click("Delete Shot “Knock”");

    assert_eq!(ui.harness.state().selection(), Selection::Nothing);
}

#[test]
fn an_edit_on_a_stale_projection_is_refused_reloaded_and_explained() {
    let mut ui = UiHarness::open();
    let project = open_project(&mut ui, |_, _| {});
    ui.hover("Add Scene");
    // Someone else edits; the window has not yet seen it.
    ui.root.create_scene(project, "Theirs").unwrap();

    ui.click_in_one_frame();

    assert_eq!(
        engine_outline(&ui).0,
        [scene("Theirs", &[])],
        "the refused edit changed nothing"
    );
    assert!(ui.mentions("the project changed"), "the user is told why");
    assert!(ui.has("Theirs"), "and the window shows what is there now");
}

#[test]
fn the_projection_catches_up_across_a_gap_of_revisions() {
    let mut ui = UiHarness::open();
    let project = open_project(&mut ui, |_, _| {});

    for name in ["One", "Two", "Three", "Four"] {
        ui.root.create_scene(project, name).unwrap();
    }
    ui.settle();

    assert_eq!(
        ui.harness.state().revision(),
        Some(ui.engine_project().1.revision)
    );
    assert!(ui.has("Four"));
}

#[test]
fn a_rename_the_engine_refuses_shows_a_message_naming_the_cause() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, planned);

    ui.click("Rename Scene “The door”");
    ui.type_text(Role::TextInput, "   ");
    ui.harness.key_press(Key::Enter);
    ui.settle();

    assert!(ui.mentions("Renaming the Scene failed"));
    assert!(ui.mentions("needs a name that isn't blank"));
    assert_eq!(engine_outline(&ui).0[1].0, "The door");
    // The message goes when the user dismisses it.
    ui.click("Dismiss");
    assert!(!ui.mentions("Renaming the Scene failed"));
}

#[test]
fn a_script_still_being_typed_is_saved_when_the_window_closes() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "A lighthouse.");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");

    ui.type_text(Role::MultilineTextInput, " At dusk.");
    eframe::App::on_exit(ui.harness.state_mut());

    let (reopened, _) = ui.root.open(&bundle).expect("the bundle is closed");
    assert_eq!(
        ui.root.snapshot(reopened).project.script,
        "A lighthouse. At dusk."
    );
}
