//! Creating, opening and closing `.studio` projects from the desktop
//! workspace, through its native dialogs and the in-process client.

mod common;

use common::TestRoot;
use common::ui::UiHarness;
use egui::Role;
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;

#[test]
fn a_project_is_created_from_the_form_with_a_folder_name_edit_rate_and_format() {
    let mut ui = UiHarness::open();
    let folder = ui.root.bundles().to_owned();
    ui.dialogs.answer(&folder);

    ui.menu("File", "New Project…");
    ui.type_text(Role::TextInput, "Lighthouse");
    ui.click("Choose folder…");
    ui.click("Edit Rate");
    ui.click("30 fps");
    ui.click("Format");
    ui.click("Landscape 16:9 (1920×1080)");
    ui.click("Create");

    let (_, snapshot) = ui.engine_project();
    assert_eq!(snapshot.project.name, "Lighthouse");
    assert_eq!(
        (
            snapshot.project.edit_rate.num(),
            snapshot.project.edit_rate.den()
        ),
        (30, 1)
    );
    assert_eq!(
        (
            snapshot.project.primary_format.width(),
            snapshot.project.primary_format.height()
        ),
        (1920, 1080)
    );
    assert!(folder.join("Lighthouse.studio").is_dir());
    assert!(ui.has("Scenes"), "the Storyboard shows the new project");
    assert_eq!(ui.dialogs.asked(), ["Where to create the project"]);
}

#[test]
fn a_project_cannot_be_created_without_a_name_or_a_folder() {
    let mut ui = UiHarness::open();
    ui.menu("File", "New Project…");
    assert!(!ui.is_enabled("Create"));

    ui.type_text(Role::TextInput, "Lighthouse");
    assert!(!ui.is_enabled("Create"), "still no folder");

    let folder = ui.root.bundles().to_owned();
    ui.dialogs.answer(&folder);
    ui.click("Choose folder…");
    assert!(ui.is_enabled("Create"));

    ui.click("Cancel");
    assert!(ui.open_projects().is_empty());
}

#[test]
fn a_cancelled_folder_dialog_changes_nothing() {
    let mut ui = UiHarness::open();
    ui.menu("File", "New Project…");

    ui.click("Choose folder…");

    assert!(ui.has("No folder chosen"));
}

#[test]
fn a_project_is_opened_from_the_folder_the_dialog_picks() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);

    ui.menu("File", "Open Project…");

    assert_eq!(ui.open_projects(), ["Pilot"]);
    assert!(ui.has("Scenes"));
    assert_eq!(ui.dialogs.asked(), ["Open a .studio project"]);
}

#[test]
fn opening_something_that_is_not_a_project_says_so_and_leaves_nothing_open() {
    let mut ui = UiHarness::open();
    let not_a_project = ui.root.bundles().to_owned();
    ui.dialogs.answer(&not_a_project);

    ui.menu("File", "Open Project…");

    assert!(ui.open_projects().is_empty());
    assert!(ui.has("No project open"));
    assert!(ui.mentions("is not a .studio project"));
}

#[test]
fn recent_projects_are_per_user_state_and_open_again_from_the_menu() {
    // Outlives the first window, as the user's disk does.
    let folder = tempfile::tempdir().unwrap();
    let mut ui = UiHarness::open();
    ui.dialogs.answer(folder.path());
    ui.menu("File", "New Project…");
    ui.type_text(Role::TextInput, "Lighthouse");
    ui.click("Choose folder…");
    ui.click("Create");
    let storage = ui.save();
    // The user quits: the engine goes with the window.
    ui.harness.state_mut().shutdown();
    drop(ui);

    let mut restarted = UiHarness::restored_in(TestRoot::new(), Some(&storage));
    assert!(restarted.open_projects().is_empty());
    restarted.click("File");
    restarted.click("Open Recent");
    restarted.click("Lighthouse.studio");

    assert_eq!(restarted.open_projects(), ["Lighthouse"]);
}

#[test]
fn closing_the_project_closes_it_through_the_api() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert_eq!(ui.open_projects(), ["Pilot"]);

    ui.menu("File", "Close Project");

    assert!(ui.open_projects().is_empty());
    assert!(ui.has("No project open"));
    // It really is closed: the bundle opens again.
    ui.root.open(&bundle).expect("the bundle is free again");
}

#[test]
fn closing_the_window_closes_the_project_and_keeps_every_edit() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Add Scene");

    // What eframe does when the window closes.
    eframe::App::on_exit(ui.harness.state_mut());

    assert!(ui.open_projects().is_empty());
    let (reopened, _) = ui.root.open(&bundle).expect("the bundle is closed");
    let scenes = ui.root.storyboard(reopened).scenes;
    assert_eq!(scenes.len(), 1, "the edit made before closing is saved");
}

#[test]
fn opening_another_project_closes_the_first() {
    let mut ui = UiHarness::open();
    let mut bundles = Vec::new();
    for name in ["First", "Second"] {
        let (project, bundle, _) = ui.root.create(name, "");
        ui.root.apply_session(Command::CloseProject { project });
        bundles.push(bundle);
    }

    for bundle in &bundles {
        ui.dialogs.answer(bundle);
        ui.menu("File", "Open Project…");
    }

    assert_eq!(ui.open_projects(), ["Second"]);
}

#[test]
fn a_cancelled_open_dialog_changes_nothing() {
    let mut ui = UiHarness::open();

    ui.menu("File", "Open Project…");

    assert!(ui.open_projects().is_empty());
    assert!(ui.has("No project open"));
    assert_eq!(ui.dialogs.asked(), ["Open a .studio project"]);
}

#[test]
fn closing_the_window_while_a_project_is_still_opening_closes_it_too() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.click("File");
    // The request is out, and the window closes before its reply is shown.
    ui.harness.get_by_label("Open Project…").click();
    ui.harness.run_ok();

    eframe::App::on_exit(ui.harness.state_mut());

    assert!(ui.open_projects().is_empty());
}
