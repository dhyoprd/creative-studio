//! Keeps what the keyboard reaches in sight. egui goes on to a widget that is
//! scrolled out of sight, and leaves it there.

use egui::{Rect, Ui};

/// Where the widget is that the keyboard has just come to, if it is in what
/// `ui` scrolls. To be asked once all of that is drawn, as Shift+Tab goes to
/// what came before.
pub(crate) fn reached(ui: &Ui) -> Option<Rect> {
    let focused = ui.memory(|memory| memory.focused())?;
    let widget = ui.ctx().read_response(focused)?;
    let seen = widget.interact_rect;
    // What is in sight beside the area that scrolls isn't in it.
    let beside = seen.is_positive() && !ui.clip_rect().intersects(seen);
    let here = widget.layer_id == ui.layer_id() && !beside;
    (widget.gained_focus() && here).then_some(widget.rect)
}

/// Scrolls `ui` to the widget that the keyboard has just come to.
pub(crate) fn follow(ui: &Ui) {
    if let Some(widget) = reached(ui) {
        ui.scroll_to_rect(widget, None);
    }
}
