//! What the pages of the Settings window have in common.

use egui::{Button, Response, Ui};
use studio_core::Error;

use crate::client::Ticket;

/// A request on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) ticket: Ticket,
    /// What the page's `heard` was when it was sent.
    pub(super) heard: u64,
}

/// A button that reads `text` and is called `name`, for there is one like it
/// in every row.
pub(super) fn named(ui: &mut Ui, enabled: bool, text: &str, name: &str) -> Response {
    ui.add_enabled(enabled, Button::new(text))
        .accessible_name(name)
}

pub(super) fn waiting(ui: &mut Ui, what: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(what);
    });
}

/// What didn't happen, and the engine's reason.
pub(super) fn told(what: &str, error: &Error) -> String {
    format!("{what}: {}", ended(&error.to_string()))
}

/// `text` with a full stop, if it has none.
pub(super) fn ended(text: &str) -> String {
    let stop = if text.ends_with('.') { "" } else { "." };
    format!("{text}{stop}")
}

/// `text` with a capital and a full stop.
pub(super) fn sentence(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    ended(&first.chain(rest).collect::<String>())
}
