//! The strip under the Set Viewport: a Shot's camera over Shot-local time,
//! with its keys and a playhead. It is no part of the Timeline, whose times
//! are the project's.

use egui::{
    EventFilter, Key, Modifiers, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, WidgetInfo, pos2,
    vec2,
};
use studio_core::{CameraPath, EditRate, Rational};

use crate::legible;
use crate::ruler::{self, RULER, Scale};
use crate::snap::{Snapping, frame, seconds};
use crate::timecode;

/// The height of the row of keys, in points.
const KEYS: f32 = 20.0;
pub(super) const HEIGHT: f32 = RULER + KEYS;
/// The room at each end, so that a key there shows whole.
const MARGIN: f32 = 8.0;
/// Half the width of a key.
const KEY: f32 = 6.0;
/// How long the strip is for a camera with nothing after its start, in
/// seconds.
const EMPTY: i64 = 5;

/// How long the strip is.
pub(super) fn length(path: &CameraPath) -> Rational {
    let last = path.keys().last().map_or(Rational::ZERO, |key| key.time);
    match last > Rational::ZERO {
        true => last,
        false => Rational::whole(EMPTY),
    }
}

/// Draws the strip of `path`, and returns where its playhead is put, which was
/// at `playhead`.
pub(super) fn show(ui: &mut Ui, path: &CameraPath, playhead: Rational, rate: EditRate) -> Rational {
    let length = length(path);
    let size = vec2(ui.available_width(), HEIGHT);
    let (area, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let room = (area.width() - 2.0 * MARGIN).max(1.0);
    let scale = Scale {
        left: area.left() + MARGIN,
        pixels_per_second: room / seconds(length) as f32,
    };
    let top = Rect::from_min_size(area.min, vec2(area.width(), RULER));
    ruler::ruler(ui, top, scale, rate);

    let snapping = Snapping {
        rate,
        targets: path.keys().iter().map(|key| key.time).collect(),
        reach: f64::from(KEY / scale.pixels_per_second),
    };
    let mut at = scrubbed(&response, scale, &snapping)
        .or_else(|| stepped(ui, &response, playhead, rate, length))
        .unwrap_or(playhead)
        .clamp(Rational::ZERO, length);
    for key in path.keys() {
        let middle = pos2(scale.x(key.time), top.bottom() + KEYS / 2.0);
        if mark(ui, middle, key.time, key.time == at, rate).clicked() {
            at = key.time;
        }
    }
    ruler::playhead(ui, scale.x(at), area.top(), area.bottom());
    if response.has_focus() {
        let stroke = ui.visuals().selection.stroke;
        ui.painter()
            .rect_stroke(area, 2.0, stroke, egui::StrokeKind::Inside);
    }
    response.widget_info(|| {
        let name = format!("Camera time {}", timecode::format(at, rate));
        WidgetInfo::slider(ui.is_enabled(), seconds(at), name)
    });
    at
}

/// Where the pointer puts the playhead, if it does.
fn scrubbed(response: &Response, scale: Scale, snapping: &Snapping) -> Option<Rational> {
    if !response.clicked() && !response.dragged() {
        return None;
    }
    response.request_focus();
    snapping.edge(scale.at(response.interact_pointer_pos()?.x))
}

/// Where the keyboard puts a playhead at `at`, while `response` has it.
fn stepped(
    ui: &Ui,
    response: &Response,
    at: Rational,
    rate: EditRate,
    length: Rational,
) -> Option<Rational> {
    if !response.has_focus() {
        return None;
    }
    let arrows = EventFilter {
        horizontal_arrows: true,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
    let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
    let by = |frames: f64| {
        let step = f64::from(rate.den()) / f64::from(rate.num());
        frame(seconds(at) + frames * step, rate)
    };
    if pressed(Key::ArrowLeft) {
        by(-1.0)
    } else if pressed(Key::ArrowRight) {
        by(1.0)
    } else if pressed(Key::Home) {
        Some(Rational::ZERO)
    } else if pressed(Key::End) {
        Some(length)
    } else {
        None
    }
}

/// A key: a diamond, which is larger and has an edge while the playhead is on
/// it.
fn mark(ui: &mut Ui, middle: Pos2, time: Rational, is_here: bool, rate: EditRate) -> Response {
    let area = Rect::from_center_size(middle, vec2(2.0 * KEY, KEYS));
    let id = ui.scope_id().with(("camera key", time));
    let response = ui.interact(area, id, Sense::click());
    let visuals = ui.style().interact(&response);
    let size = if is_here { KEY } else { KEY - 1.5 };
    let tips = [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)];
    let tips = tips.map(|(x, y)| middle + vec2(x, y) * size).to_vec();
    let edge = match is_here || response.has_focus() {
        true => Stroke::new(1.5, ui.visuals().strong_text_color()),
        false => Stroke::NONE,
    };
    let fill = legible::legible(visuals.fg_stroke.color, ui.visuals());
    ui.painter().add(Shape::convex_polygon(tips, fill, edge));
    let name = format!("Camera key at {}", timecode::format(time, rate));
    response.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_here, name.clone())
    });
    response.on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{Camera, CameraKey};

    #[test]
    fn the_strip_is_as_long_as_the_last_key_or_else_5_seconds() {
        let path = |times: &[Rational]| {
            let camera = Camera::default();
            let keys = times.iter().map(|&time| CameraKey { time, camera });
            CameraPath::new(keys.collect()).unwrap()
        };
        let late = Rational::new(25, 2).unwrap();
        assert_eq!(length(&path(&[Rational::ZERO])), Rational::whole(5));
        assert_eq!(length(&path(&[Rational::ZERO, late])), late);
        assert_eq!(length(&path(&[late])), late);
    }
}
