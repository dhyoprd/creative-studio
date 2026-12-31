//! The strip under the Set Viewport: a Shot's camera over Shot-local time,
//! with its keys and a playhead. It is no part of the Timeline, whose times
//! are the project's.

use egui::{
    EventFilter, Key, Modifiers, PointerButton, Pos2, Rect, Response, Sense, Shape, Stroke, Ui,
    WidgetInfo, pos2, vec2,
};
use studio_core::{CameraPath, CameraProblem, EditRate, Rational};

use super::edit::Change;
use crate::legible;
use crate::ruler::{self, RULER, Scale};
use crate::snap::{Grid, Snapping, frame, seconds};
use crate::timecode;

/// The height of the row of keys, in points.
const KEYS: f32 = 20.0;
pub(super) const HEIGHT: f32 = RULER + KEYS;
/// The room at each end, so that a key there shows whole.
const MARGIN: f32 = 8.0;
/// Half the width of a key.
const KEY: f32 = 6.0;
/// How long the strip is for a camera with no clip and nothing after its
/// start, in seconds.
const EMPTY: i64 = 5;

/// How long the strip of `path` is: as long as `clip`, the longest that the
/// camera feeds, or else to the last key. Keys after the clip's end stay in
/// reach.
pub(super) fn length(path: &CameraPath, clip: Option<Rational>) -> Rational {
    let last = path.keys().last().map_or(Rational::ZERO, |key| key.time);
    let length = clip.map_or(last, |clip| clip.max(last));
    match length > Rational::ZERO {
        true => length,
        false => Rational::whole(EMPTY),
    }
}

/// The strip, and the drag of one of its keys.
#[derive(Debug, Default)]
pub(super) struct Strip {
    drag: Option<Drag>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    /// Where the key was, and is now.
    from: Rational,
    at: Rational,
    /// How long the strip was. It stays so, for the pointer to keep its place.
    length: Rational,
}

/// What the strip did.
#[derive(Debug)]
pub(super) struct Outcome {
    pub(super) playhead: Rational,
    pub(super) change: Option<Change>,
    /// Why what the user tried can't be.
    pub(super) refused: Option<String>,
}

impl Strip {
    pub(super) fn is_dragged(&self) -> bool {
        self.drag.is_some()
    }

    /// Draws the strip of `path` with its playhead at `playhead`. The longest
    /// clip that the camera feeds is `clip` long. While a key is dragged,
    /// `path` is still as it was before.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        path: &CameraPath,
        clip: Option<Rational>,
        playhead: Rational,
        rate: EditRate,
    ) -> Outcome {
        let length = self
            .drag
            .map_or_else(|| length(path, clip), |drag| drag.length);
        let size = vec2(ui.available_width(), HEIGHT);
        let (area, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let room = (area.width() - 2.0 * MARGIN).max(1.0);
        let scale = Scale {
            left: area.left() + MARGIN,
            pixels_per_second: room / seconds(length) as f32,
        };
        let top = Rect::from_min_size(area.min, vec2(area.width(), RULER));
        ruler::ruler(ui, top, scale, rate);
        if let Some(clip) = clip.filter(|clip| *clip < length) {
            after_the_end(ui, area, scale.x(clip));
        }

        let snapping = Snapping {
            grid: Grid::Frames(rate),
            targets: path.keys().iter().map(|key| key.time).collect(),
            reach: f64::from(KEY / scale.pixels_per_second),
        };
        let mut out = Outcome {
            playhead: scrubbed(&response, scale, &snapping)
                .or_else(|| stepped(ui, &response, playhead, rate, length))
                .map_or(playhead, |at| at.clamp(Rational::ZERO, length)),
            change: None,
            refused: None,
        };
        let id = ui.scope_id();
        let mark_of = |index: usize| id.with(("camera key", index));
        let middle = |time| pos2(scale.x(time), top.bottom() + KEYS / 2.0);
        let marks: Vec<_> = (path.keys().iter().enumerate())
            .map(|(index, key)| {
                let area = Rect::from_center_size(middle(key.time), vec2(2.0 * KEY, KEYS));
                let sense = Sense::click_and_drag();
                (key.time, ui.interact(area, mark_of(index), sense))
            })
            .collect();
        let mut has_focus = response.has_focus().then_some(out.playhead);
        for (time, mark) in &marks {
            if mark.clicked() || mark.drag_started_by(PointerButton::Primary) {
                mark.request_focus();
                out.playhead = *time;
            }
            if mark.has_focus() {
                has_focus = Some(*time);
            }
            self.dragged(ui, path, (*time, mark), scale, length, rate, &mut out);
            if let Some(to) = nudged(ui, mark, *time, rate) {
                retime(path, *time, to, rate, &mut out);
            }
        }
        if let Some(time) = has_focus.filter(|time| snapping.targets.contains(time))
            && self.drag.is_none()
            && ui.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Delete)
                    || input.consume_key(Modifiers::NONE, Key::Backspace)
            })
        {
            out.playhead = time;
            match deleted(path, time) {
                Ok(path) => out.change = Some(Change::set(path)),
                Err(why) => out.refused = Some(why),
            }
        }
        // The keyboard stays with a key that has come before or after another.
        if let Some(Change {
            path,
            edit: Some(_),
        }) = &out.change
        {
            let index = path.keys().iter().position(|key| key.time == out.playhead);
            if let Some(index) = index {
                ui.memory_mut(|memory| memory.request_focus(mark_of(index)));
            } else {
                response.request_focus();
            }
        }

        for (time, response) in marks {
            let time = match self.drag {
                Some(drag) if drag.from == time => drag.at,
                _ => time,
            };
            let is_refused = out.refused.is_some() && time == out.playhead;
            mark(
                ui,
                middle(time),
                response,
                (time, rate),
                out.playhead,
                is_refused,
            );
        }
        ruler::playhead(ui, scale.x(out.playhead), area.top(), area.bottom());
        if response.has_focus() {
            let stroke = ui.visuals().selection.stroke;
            ui.painter()
                .rect_stroke(area, 2.0, stroke, egui::StrokeKind::Inside);
        }
        response.widget_info(|| {
            let name = format!("Camera time {}", timecode::format(out.playhead, rate));
            WidgetInfo::slider(ui.is_enabled(), seconds(out.playhead), name)
        });
        out
    }

    /// Follows the pointer with the key at `time`, if it has it.
    #[expect(clippy::too_many_arguments, reason = "all of one drag")]
    fn dragged(
        &mut self,
        ui: &Ui,
        path: &CameraPath,
        (time, mark): (Rational, &Response),
        scale: Scale,
        length: Rational,
        rate: EditRate,
        out: &mut Outcome,
    ) {
        if mark.drag_started_by(PointerButton::Primary) {
            self.drag = Some(Drag {
                from: time,
                at: time,
                length,
            });
        }
        let Some(drag) = self.drag.as_mut().filter(|drag| drag.from == time) else {
            return;
        };
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.drag = None;
            out.playhead = time;
            return;
        }
        let by = mark.total_drag_delta().map_or(0.0, |by| by.x);
        if by != 0.0 {
            let at = seconds(time) + f64::from(by / scale.pixels_per_second);
            let at = frame(at, rate).map_or(drag.at, |at| at.max(Rational::ZERO));
            drag.at = at;
        }
        let at = drag.at;
        out.playhead = at;
        let is_over = !mark.dragged();
        if is_over {
            self.drag = None;
        }
        if at == time {
            return;
        }
        retime(path, time, at, rate, out);
        match &mut out.change {
            Some(change) if !is_over => change.edit = None,
            Some(_) => {}
            None if is_over => out.playhead = time,
            None => {}
        }
    }
}

/// Marks what of the strip in `area` comes after the clip, which ends at `x`.
fn after_the_end(ui: &mut Ui, area: Rect, x: f32) {
    let after = Rect::from_min_max(pos2(x, area.top()), area.max);
    let visuals = ui.visuals();
    let (shade, line) = (
        visuals.faint_bg_color,
        visuals.widgets.noninteractive.fg_stroke,
    );
    let painter = ui.painter_at(area);
    painter.rect_filled(after, 0.0, shade);
    for y in [0.2, 0.4, 0.6, 0.8].map(|share| area.top() + share * area.height()) {
        painter.vline(x, y - 3.0..=y + 3.0, line);
    }
    let name = "After the video's end: no Endpoint makes this part";
    let id = ui.scope_id().with("after the end");
    let response = ui.interact(after, id, Sense::hover()).on_hover_text(name);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, name));
}

/// Puts the key at `from` to `to`, or says why it can't be there.
fn retime(path: &CameraPath, from: Rational, to: Rational, rate: EditRate, out: &mut Outcome) {
    match path.retimed(from, to) {
        Ok(path) => {
            out.playhead = to;
            out.change = Some(Change::set(path));
        }
        Err(CameraProblem::SameTime { time }) => {
            let time = timecode::format(time, rate);
            out.refused = Some(format!("Another key is at {time} already"));
        }
        Err(problem) => out.refused = Some(format!("The key can't go there: {problem}")),
    }
}

/// `path` without its key at `time`, or why it needs it.
pub(super) fn deleted(path: &CameraPath, time: Rational) -> Result<CameraPath, String> {
    path.without(time).map_err(|problem| match problem {
        CameraProblem::NoKeys => "A camera's last key can't be deleted".to_owned(),
        problem => problem.to_string(),
    })
}

/// Where the keyboard puts the key at `time`, while `mark` has it.
fn nudged(ui: &Ui, mark: &Response, time: Rational, rate: EditRate) -> Option<Rational> {
    if !mark.has_focus() {
        return None;
    }
    keep_arrows(ui, mark);
    let pressed = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
    let to = if pressed(Modifiers::SHIFT, Key::ArrowLeft) {
        time.checked_sub(Rational::whole(1))
    } else if pressed(Modifiers::SHIFT, Key::ArrowRight) {
        time.checked_add(Rational::whole(1))
    } else if pressed(Modifiers::NONE, Key::ArrowLeft) {
        frames_on(time, -1.0, rate)
    } else if pressed(Modifiers::NONE, Key::ArrowRight) {
        frames_on(time, 1.0, rate)
    } else {
        None
    };
    to.map(|to| to.max(Rational::ZERO)).filter(|to| *to != time)
}

/// Has the arrows go to `response` and not to the next widget.
fn keep_arrows(ui: &Ui, response: &Response) {
    let arrows = EventFilter {
        horizontal_arrows: true,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
}

/// The Frame `frames` after the one nearest `at`.
fn frames_on(at: Rational, frames: f64, rate: EditRate) -> Option<Rational> {
    let step = f64::from(rate.den()) / f64::from(rate.num());
    frame(seconds(at) + frames * step, rate)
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
    keep_arrows(ui, response);
    let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
    if pressed(Key::ArrowLeft) {
        frames_on(at, -1.0, rate)
    } else if pressed(Key::ArrowRight) {
        frames_on(at, 1.0, rate)
    } else if pressed(Key::Home) {
        Some(Rational::ZERO)
    } else if pressed(Key::End) {
        Some(length)
    } else {
        None
    }
}

/// Draws a key around `middle`: a diamond, which is larger and has an edge
/// while the playhead is on it, and is crossed out where it can't be dropped.
fn mark(
    ui: &Ui,
    middle: Pos2,
    response: Response,
    (time, rate): (Rational, EditRate),
    playhead: Rational,
    is_refused: bool,
) {
    let is_here = time == playhead;
    let visuals = ui.style().interact(&response);
    let size = if is_here { KEY } else { KEY - 1.5 };
    let tips = [(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)];
    let tips = tips.map(|(x, y)| middle + vec2(x, y) * size);
    let strong = Stroke::new(1.5, ui.visuals().strong_text_color());
    let edge = match is_here || response.has_focus() {
        true => strong,
        false => Stroke::NONE,
    };
    let fill = legible::legible(visuals.fg_stroke.color, ui.visuals());
    ui.painter()
        .add(Shape::convex_polygon(tips.to_vec(), fill, edge));
    if response.has_focus() {
        // Under it, where neither its edge nor the playhead is.
        let (left, right) = (
            middle + vec2(-KEY, KEYS / 2.0),
            middle + vec2(KEY, KEYS / 2.0),
        );
        let up = vec2(0.0, -1.0);
        ui.painter().line_segment([left + up, right + up], strong);
    }
    if is_refused {
        let stroke = Stroke::new(2.0, legible::warning(ui.visuals()));
        for corner in [vec2(1.0, 1.0), vec2(1.0, -1.0)] {
            let corner = corner * KEY;
            ui.painter()
                .line_segment([middle - corner, middle + corner], stroke);
        }
    }
    let name = format!("Camera key at {}", timecode::format(time, rate));
    response.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), is_here, name.clone())
    });
    response.on_hover_text(name);
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{Camera, CameraKey};

    #[test]
    fn without_a_clip_the_strip_is_as_long_as_the_last_key_or_else_5_seconds() {
        let path = |times: &[Rational]| {
            let camera = Camera::default();
            let keys = times.iter().map(|&time| CameraKey { time, camera });
            CameraPath::new(keys.collect()).unwrap()
        };
        let late = Rational::new(25, 2).unwrap();
        assert_eq!(length(&path(&[Rational::ZERO]), None), Rational::whole(5));
        assert_eq!(length(&path(&[Rational::ZERO, late]), None), late);
        assert_eq!(length(&path(&[late]), None), late);
    }

    #[test]
    fn the_strip_is_as_long_as_the_clip_and_leaves_no_key_out() {
        let camera = Camera::default();
        let keys = [0, 4].map(|at| CameraKey {
            time: Rational::whole(at),
            camera,
        });
        let path = CameraPath::new(keys.to_vec()).unwrap();
        for (clip, expected) in [(8, 8), (4, 4), (3, 4)] {
            let clip = Some(Rational::whole(clip));
            assert_eq!(length(&path, clip), Rational::whole(expected));
        }
    }
}
