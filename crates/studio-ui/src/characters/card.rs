//! What the card of a Character and that of a Voice have in common: its name with
//! what can be done to all of it, and the question before it is deleted.

use egui::{Align, Label, Layout, RichText, Role, Ui, WidgetInfo};
use studio_core::{AssetId, MediaKind, Project};

use crate::rows::action;

/// What was clicked beside the name.
pub(super) struct Header {
    pub(super) rename: bool,
    pub(super) delete: bool,
}

/// Draws the name of a `what`, such as a Voice, unless it is being renamed, and its
/// buttons. `add` draws another one.
pub(super) fn header(
    ui: &mut Ui,
    (what, name): (&str, &str),
    is_renamed: bool,
    add: impl FnOnce(&mut Ui),
) -> Header {
    let of_row = |ui: &mut Ui| {
        let delete = action(ui, "Delete", &format!("Delete {what} “{name}”")).clicked();
        let rename = action(ui, "Rename", &format!("Rename {what} “{name}”")).clicked();
        add(ui);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if !is_renamed {
                ui.add(Label::new(RichText::new(name).strong()).truncate());
            }
        });
        Header { rename, delete }
    };
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), of_row)
            .inner
    })
    .inner
}

/// The Assets of this `kind`, to be added without dragging them. `none` is said if
/// there are none. Returns the one picked.
pub(super) fn add_menu(
    ui: &mut Ui,
    project: &Project,
    kind: MediaKind,
    label: &str,
    none: &str,
) -> Option<AssetId> {
    let offered = || project.assets.iter().filter(|asset| asset.kind() == kind);
    let mut picked = None;
    let menu = ui.menu_button(RichText::new("Add").small(), |ui| {
        if offered().next().is_none() {
            ui.weak(none);
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for asset in offered() {
                if ui.button(&asset.name).clicked() {
                    picked = Some(asset.id);
                }
            }
        });
    });
    (menu.response).widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    picked
}

/// Asks `question` of what is called `name`. Returns whether it is to be deleted,
/// once the user says.
pub(super) fn before_deleting(ui: &mut Ui, question: &str, name: &str) -> Option<bool> {
    ui.label(question);
    ui.horizontal(|ui| {
        let delete = action(ui, "Delete", &format!("Delete “{name}” all the same"));
        let keep = action(ui, "Keep", &format!("Keep “{name}”"));
        let escaped = ui.input(|input| input.key_pressed(egui::Key::Escape));
        match delete.clicked() {
            true => Some(true),
            false => (keep.clicked() || escaped).then_some(false),
        }
    })
    .inner
}
