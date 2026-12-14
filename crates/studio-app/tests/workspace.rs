//! The desktop workspace, headless: it opens on `studio-render`'s device with
//! docked panels, its presets and persisted layout, and its two typefaces.

mod common;

use common::ui::{MemoryStorage, PANELS, UiHarness, WINDOW};
use eframe::egui::{self, FontFamily};
use studio_ui::fonts;

#[test]
fn opens_the_workspace_and_renders_frames() {
    let mut ui = UiHarness::open();

    for panel in PANELS {
        let header = ui.rect(panel);
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, WINDOW).contains_rect(header),
            "the {panel} header is off screen: {header:?}"
        );
    }
    let frame = ui.harness.render().expect("a rendered frame");
    assert_eq!(
        (frame.width(), frame.height()),
        (WINDOW.x as u32, WINDOW.y as u32)
    );
    assert!(
        frame.pixels().any(|pixel| pixel != frame.get_pixel(0, 0)),
        "nothing was drawn"
    );
}

#[test]
fn manrope_is_proportional_and_conda_is_the_display_family() {
    let ui = UiHarness::open();

    let families = ui
        .harness
        .ctx
        .fonts(|fonts| fonts.definitions().families.clone());
    let proportional = &families[&FontFamily::Proportional];
    let display = &families[&fonts::display()];

    assert_eq!(proportional[0], "Manrope-Regular");
    assert_eq!(display[0], "Conda-Regular");
    // egui's own fonts still cover what neither face does.
    assert!(proportional.len() > 1, "{proportional:?}");
    assert!(display.len() > 1, "{display:?}");
}

#[test]
fn headers_and_empty_states_are_set_in_the_display_face() {
    let ui = UiHarness::open();

    for text in ["Creative Studio", "Storyboard", "No project open"] {
        assert_eq!(ui.families_of(text), [fonts::display()], "{text}");
    }
}

#[test]
fn each_preset_rearranges_the_panels() {
    let mut ui = UiHarness::open();

    ui.click("Story");
    let story = ui.headers();
    let storyboard = ui.rect("Storyboard");
    assert!(story.iter().all(|other| storyboard.min.x <= other.min.x));

    ui.click("Shot");
    let shot = ui.headers();
    assert!(ui.rect("Node Graph").min.x > ui.rect("Storyboard").min.x);
    assert!(ui.rect("Node Graph").min.x < ui.rect("Preview Viewport").min.x);

    ui.click("Edit");
    let edit = ui.headers();
    let timeline = ui.rect("Timeline");
    assert!(timeline.min.y > ui.rect("Preview Viewport").min.y);
    assert!(timeline.min.y > ui.rect("Inspector").min.y);

    assert_ne!(story, shot);
    assert_ne!(shot, edit);
    assert_ne!(story, edit);
}

#[test]
fn no_preset_hides_or_cuts_off_a_header() {
    let mut ui = UiHarness::open();

    for preset in ["Story", "Shot", "Edit"] {
        ui.click(preset);
        for panel in PANELS {
            assert!(ui.shows_whole(panel), "{panel} in {preset}");
        }
    }
}

#[test]
fn the_layout_is_restored_after_a_restart() {
    let mut ui = UiHarness::open();
    let fresh = ui.headers();
    ui.click("Edit");
    let left = ui.headers();
    assert_ne!(left, fresh);

    let storage = ui.save();
    drop(ui);
    let restored = UiHarness::restored(Some(&storage));

    assert_eq!(restored.headers(), left);
}

#[test]
fn a_panel_dragged_elsewhere_stays_there_after_a_restart() {
    let mut ui = UiHarness::open();
    let before = ui.rect("Inspector");
    // Onto the Storyboard's tab bar, to sit beside it.
    let target = ui.rect("Storyboard").right_center() + egui::vec2(20.0, 0.0);

    ui.harness.drag_at(before.center());
    ui.harness.run();
    ui.harness.hover_at(target);
    ui.harness.run();
    ui.harness.drop_at(target);
    ui.harness.run();

    let moved = ui.rect("Inspector");
    assert_eq!(moved.min.y, ui.rect("Storyboard").min.y, "not docked");
    assert_ne!(moved, before);

    let storage = ui.save();
    drop(ui);
    assert_eq!(UiHarness::restored(Some(&storage)).rect("Inspector"), moved);
}

#[test]
fn an_unreadable_stored_layout_opens_the_default_one() {
    let mut saved = UiHarness::open();
    let fresh = saved.headers();
    saved.click("Edit");
    let mut storage: MemoryStorage = saved.save();
    drop(saved);
    for value in storage.0.values_mut() {
        value.truncate(value.len() / 2);
    }

    assert_eq!(UiHarness::restored(Some(&storage)).headers(), fresh);
}
