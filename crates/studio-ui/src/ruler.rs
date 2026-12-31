//! Time across a panel: where a time falls, the ruler of timecode and the
//! playhead. The Timeline and the Set Viewport's strip share it.

use egui::{Align2, Pos2, Rect, Stroke, Ui, pos2};
use studio_core::{EditRate, Rational};

use crate::snap::{frame, seconds};
use crate::timecode;

/// The height of the ruler, in points.
pub(crate) const RULER: f32 = 22.0;
/// The least room between two labels of the ruler.
const LABEL_ROOM: f32 = 84.0;

/// Where times fall across a panel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scale {
    /// The x of time 0.
    pub(crate) left: f32,
    pub(crate) pixels_per_second: f32,
}

impl Scale {
    pub(crate) fn x(self, time: Rational) -> f32 {
        self.x_of(seconds(time))
    }

    /// Where `seconds` is.
    pub(crate) fn x_of(self, seconds: f64) -> f32 {
        self.left + (seconds * f64::from(self.pixels_per_second)) as f32
    }

    /// The time at `x`, in seconds.
    pub(crate) fn at(self, x: f32) -> f64 {
        f64::from(x - self.left) / f64::from(self.pixels_per_second)
    }
}

/// The ruler across `area`: a tick and a timecode every so many frames.
pub(crate) fn ruler(ui: &Ui, area: Rect, scale: Scale, rate: EditRate) {
    let visuals = ui.visuals();
    let painter = ui.painter();
    painter.rect_filled(area, 0.0, visuals.faint_bg_color);
    let step = tick_frames(scale.pixels_per_second, rate);
    let step_seconds = step as f64 * f64::from(rate.den()) / f64::from(rate.num());
    let visible = ui.clip_rect().intersect(area);
    let first = (scale.at(visible.left()) / step_seconds).floor().max(0.0) as u64;
    let last = (scale.at(visible.right()) / step_seconds).ceil().max(0.0) as u64;
    for tick in first..=last {
        let at = tick as f64 * step_seconds;
        let Some(time) = frame(at, rate) else { break };
        let x = scale.x(time);
        painter.vline(
            x,
            area.bottom() - 6.0..=area.bottom(),
            visuals.widgets.noninteractive.fg_stroke,
        );
        painter.text(
            pos2(x + 3.0, area.top() + 2.0),
            Align2::LEFT_TOP,
            timecode::format(time, rate),
            egui::TextStyle::Small.resolve(ui.style()),
            visuals.weak_text_color(),
        );
    }
}

/// How many frames apart the ruler's labels are, so that they don't meet.
fn tick_frames(pixels_per_second: f32, rate: EditRate) -> u64 {
    let second = u64::from(timecode::nominal(rate));
    let per_frame = f64::from(pixels_per_second) * f64::from(rate.den()) / f64::from(rate.num());
    let fits = |frames: u64| frames as f64 * per_frame >= f64::from(LABEL_ROOM);
    let short = [1, 2, 5, 10].into_iter().filter(|&frames| frames < second);
    let long = [1, 2, 5, 10, 30, 60, 120, 300, 600, 1800, 3600].map(|secs| secs * second);
    short
        .chain(long)
        .find(|&f| fits(f))
        .unwrap_or(36_000 * second)
}

/// The playhead, from `top` to `bottom`.
pub(crate) fn playhead(ui: &Ui, x: f32, top: f32, bottom: f32) {
    let color = ui.visuals().warn_fg_color;
    ui.painter().vline(x, top..=bottom, Stroke::new(1.5, color));
    ui.painter()
        .circle_filled(Pos2::new(x, top + 3.0), 3.0, color);
}
