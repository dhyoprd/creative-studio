//! Rows of a list: how one is drawn, where a drop lands among them, and the
//! small buttons on them.

use std::any::Any;
use std::sync::Arc;

use egui::{
    Align, Color32, Context, DragAndDrop, Id, Layout, Pos2, Rect, Response, Role, Sense, Ui,
    UiBuilder, WidgetInfo, vec2,
};

use crate::legible;

/// A small button that a screen reader, and a test, can tell from the same
/// button on another row by `label`.
pub(crate) fn action(ui: &mut Ui, text: &str, label: &str) -> Response {
    let response = ui.small_button(text);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    response
}

/// How much higher a row is for each small line of text after its first.
const SECOND_LINE: f32 = 14.0;

/// How high a [`row`] of `lines` lines is.
pub(crate) fn height(ui: &Ui, lines: u8) -> f32 {
    ui.spacing().interact_size.y + 6.0 + f32::from(lines - 1) * SECOND_LINE
}

/// What one drawn row gives back.
pub(crate) struct Row {
    pub(crate) response: Response,
    pub(crate) rect: Rect,
}

/// A row of `lines` lines of text across the list: highlighted when selected, and
/// draggable when it carries a payload. What it holds is drawn over it, so
/// its own buttons take their clicks first.
pub(crate) fn row<Payload: Any + Send + Sync>(
    ui: &mut Ui,
    id: Id,
    lines: u8,
    selected: bool,
    payload: Option<Payload>,
    contents: impl FnOnce(&mut Ui),
) -> Row {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height(ui, lines)));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if let Some(payload) = payload {
        response.dnd_set_drag_payload(payload);
    }
    let visuals = ui.visuals();
    let fill = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        // Any stronger, and grey text on it is hard to read.
        visuals.faint_bg_color
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    if response.has_focus() {
        let stroke = visuals.widgets.active.fg_stroke;
        let inside = egui::StrokeKind::Inside;
        ui.painter().rect_stroke(rect, 3.0, stroke, inside);
    }
    let mut inner = ui.new_child(
        // So that its buttons keep the keyboard when the row moves.
        UiBuilder::new()
            .scope_id(id.with("contents"))
            .max_rect(rect.shrink2(vec2(6.0, 2.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    if selected {
        legible::on_selection(&mut inner);
    }
    contents(&mut inner);
    Row { response, rect }
}

/// What `pick` finds in the `Payload` let go over `area` this frame, if one was,
/// for another panel than the one it is from. While something it finds is being dragged
/// over it, `area` is outlined.
pub(crate) fn dropped<Payload: Any + Copy + Send + Sync, Wanted>(
    ui: &Ui,
    area: Rect,
    pick: impl FnOnce(Payload) -> Option<Wanted>,
) -> Option<Wanted> {
    let ctx = ui.ctx();
    let wanted = pick(*DragAndDrop::payload::<Payload>(ctx)?)?;
    let (released, at) = ctx.input(|i| (i.pointer.any_released(), i.pointer.latest_pos()));
    // What is scrolled out of sight is where another panel is.
    let area = area.intersect(ui.clip_rect());
    if !at.is_some_and(|at| area.contains(at)) {
        return None;
    }
    if released {
        DragAndDrop::clear_payload(ctx);
        return Some(wanted);
    }
    let stroke = ui.visuals().selection.stroke;
    let inside = egui::StrokeKind::Inside;
    ui.painter().rect_stroke(area, 2.0, stroke, inside);
    None
}

/// Follows what is dragged over a list from one frame to the next.
#[derive(Debug, Default)]
pub(crate) struct Dragging {
    /// Where the pointer last was, for a release that carries no position.
    pointer: Option<Pos2>,
}

/// What is being dragged this frame.
pub(crate) struct Drag<Payload> {
    pub(crate) payload: Arc<Payload>,
    pub(crate) at: Pos2,
    /// It was let go just now.
    pub(crate) released: bool,
}

impl Dragging {
    /// The `Payload` that is being dragged, if one is.
    pub(crate) fn follow<Payload: Any + Send + Sync>(
        &mut self,
        ctx: &Context,
    ) -> Option<Drag<Payload>> {
        let Some(payload) = DragAndDrop::payload::<Payload>(ctx) else {
            self.pointer = None;
            return None;
        };
        let (at, released) = ctx.input(|input| {
            let pointer = &input.pointer;
            (pointer.latest_pos(), pointer.any_released())
        });
        let at = at.or(self.pointer);
        self.pointer = at.filter(|_| !released);
        Some(Drag {
            payload,
            at: at?,
            released,
        })
    }
}

/// The position among `others`, which are stacked top to bottom, whose
/// centres `y` is below, and a line to draw there inside `area`.
fn slot(others: &[&Rect], y: f32, area: Rect) -> (usize, Rect) {
    let index = others.iter().filter(|rect| rect.center().y < y).count();
    let line_y = match (index.checked_sub(1).map(|i| others[i]), others.get(index)) {
        (Some(before), Some(after)) => (before.bottom() + after.top()) / 2.0,
        (Some(before), None) => before.bottom() + 1.0,
        (None, Some(after)) => after.top() - 1.0,
        (None, None) => area.center().y,
    };
    let line = Rect::from_min_size(
        Pos2::new(area.left(), line_y - 1.0),
        vec2(area.width(), 2.0),
    );
    (index, line)
}

/// Where `dragged`, let go at `y`, lands among the other `rows` of its list, and
/// the line to draw there inside `area`.
pub(crate) fn landing<Id: PartialEq>(
    rows: &[(Id, Rect)],
    dragged: &Id,
    y: f32,
    area: Rect,
) -> (usize, Rect) {
    let others = rows.iter().filter(|(id, _)| id != dragged);
    let others: Vec<&Rect> = others.map(|(_, rect)| rect).collect();
    slot(&others, y, area)
}

/// Draws the `line` that says where what is dragged lands.
pub(crate) fn draw_landing(ui: &Ui, line: Rect) {
    ui.painter()
        .rect_filled(line, 1.0, ui.visuals().selection.stroke.color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(top: f32, bottom: f32) -> Rect {
        Rect::from_min_max(Pos2::new(0.0, top), Pos2::new(100.0, bottom))
    }

    #[test]
    fn a_drop_lands_among_the_others_by_where_the_pointer_is_below_their_centres() {
        let (a, b, c) = (rect(0.0, 10.0), rect(12.0, 22.0), rect(24.0, 34.0));
        let others = [&a, &b, &c];
        let area = rect(0.0, 40.0);

        assert_eq!(slot(&others, 2.0, area).0, 0);
        assert_eq!(slot(&others, 15.0, area).0, 1);
        assert_eq!(slot(&others, 25.0, area).0, 2);
        assert_eq!(slot(&others, 39.0, area).0, 3);
        assert_eq!(slot(&[], 5.0, area).0, 0);
    }

    #[test]
    fn a_line_is_drawn_between_the_rows_it_lands_between() {
        let (a, b) = (rect(0.0, 10.0), rect(12.0, 22.0));

        let (index, line) = slot(&[&a, &b], 16.0, rect(0.0, 30.0));

        assert_eq!(index, 1);
        assert_eq!(line.center().y, 11.0);
    }
}
