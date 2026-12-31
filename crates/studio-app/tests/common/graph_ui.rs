//! The Node Graph as a user sees it. The canvas is a panned, zoomed layer,
//! where a widget's accessibility rect isn't where it is drawn. So Nodes and
//! pins are found by where their text is painted.

use egui::{Pos2, pos2};

use super::ui::UiHarness;

/// Where a pin is from the text of its port, in canvas units: the canvas is
/// zoomed, so the labels' height says how many screen points one is.
pub const PIN: f32 = 9.4;

/// The height of a port's label, in canvas units.
pub const LABEL_HEIGHT: f32 = 12.0;

/// Where the Node titled `title` is drawn, on its header.
pub fn header(ui: &UiHarness, title: &str) -> Pos2 {
    let found = ui.painted_at(title);
    assert_eq!(found.len(), 1, "{title:?} is drawn {} times", found.len());
    found[0].center()
}

/// Where a port is, by the text of its label: the Node's `n`th label of
/// that text, counting from the left.
pub fn label_rect(ui: &UiHarness, text: &str, n: usize) -> egui::Rect {
    let mut found = ui.painted_at(text);
    found.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    *found
        .get(n)
        .unwrap_or_else(|| panic!("no label {text:?} number {n}: {found:?}"))
}

/// The pin of the input labelled `text`.
pub fn input_pin(ui: &UiHarness, text: &str, n: usize) -> Pos2 {
    let rect = label_rect(ui, text, n);
    let zoom = rect.height() / LABEL_HEIGHT;
    pos2(rect.left() - PIN * zoom, rect.center().y)
}

/// The pin of the output labelled `text`. An output's label is aligned right,
/// so it is painted leftwards from what [`label_rect`] has as its left.
pub fn output_pin(ui: &UiHarness, text: &str, n: usize) -> Pos2 {
    let rect = label_rect(ui, text, n);
    let zoom = rect.height() / LABEL_HEIGHT;
    pos2(rect.left() + PIN * zoom, rect.center().y)
}
