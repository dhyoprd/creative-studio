//! The question before something that is used is deleted.

use egui::Ui;

use crate::rows::action;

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
