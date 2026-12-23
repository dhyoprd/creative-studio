//! How the Timeline is laid out and painted: where a time falls, the ruler,
//! and a Clip with what it says of itself. It decides nothing.

use egui::{Align2, Pos2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use studio_core::{Clip, ClipSource, EditRate, Project, Rational};

use super::snap::{frame, seconds};
use crate::timecode;

/// The height of the ruler and of each Track's lane, in points.
pub(super) const RULER: f32 = 22.0;
pub(super) const LANE: f32 = 44.0;
/// The width of the column that names the Tracks.
pub(super) const HEADER: f32 = 64.0;
/// How near, in points, the playhead and Clip edges catch a drag.
pub(super) const REACH: f32 = 8.0;
/// How wide, in points, the handle at each edge of a Clip is.
pub(super) const HANDLE: f32 = 6.0;
/// The least room between two labels of the ruler.
const LABEL_ROOM: f32 = 84.0;

/// Where Timeline times fall across the lanes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Scale {
    /// The x of time 0.
    pub(super) left: f32,
    pub(super) pixels_per_second: f32,
}

impl Scale {
    pub(super) fn x(self, time: Rational) -> f32 {
        self.left + (seconds(time) * f64::from(self.pixels_per_second)) as f32
    }

    /// The Timeline time at `x`, in seconds.
    pub(super) fn at(self, x: f32) -> f64 {
        f64::from(x - self.left) / f64::from(self.pixels_per_second)
    }

    /// The box of a Clip in the lane whose top is `top`.
    pub(super) fn clip(self, clip: &Clip, top: f32) -> Rect {
        let left = self.x(clip.start);
        let right = clip.end().map_or(left, |end| self.x(end));
        Rect::from_min_max(
            pos2(left, top + 2.0),
            pos2(right.max(left + 2.0), top + LANE - 2.0),
        )
    }
}

/// The ruler across `area`: a tick and a timecode every so many frames.
pub(super) fn ruler(ui: &Ui, area: Rect, scale: Scale, rate: EditRate) {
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

/// What a Clip says of itself.
pub(super) struct Caption {
    /// The name of its Shot or Asset.
    pub(super) name: String,
    /// Which Take it shows, whether it is pinned, and whether that Take is
    /// only audio, which shows nothing.
    pub(super) detail: String,
    /// Where it stops showing, if that is short of its end.
    pub(super) short_at: Option<Rational>,
}

/// The name of the Shot or Asset a Clip places.
pub(crate) fn source_name(project: &Project, source: &ClipSource) -> String {
    match *source {
        ClipSource::Shot { shot, .. } => project
            .storyboard
            .shot(shot)
            .map_or_else(|| format!("Shot {shot}"), |shot| shot.name.clone()),
        ClipSource::Asset { asset } => project
            .assets
            .iter()
            .find(|a| a.id == asset)
            .map_or_else(|| format!("Asset {asset}"), |a| a.name.clone()),
    }
}

pub(super) fn caption(project: &Project, clip: &Clip) -> Caption {
    let detail = match clip.source {
        ClipSource::Shot { shot, pinned_take } => {
            let selected = project.storyboard.shot(shot).and_then(|s| s.selected_take);
            let take = pinned_take.or(selected);
            let take = take.map_or_else(|| "No Take".to_owned(), |take| format!("Take {take}"));
            let pinned = if pinned_take.is_some() {
                " · Pinned"
            } else {
                ""
            };
            // It can only come to follow one: placing one is refused.
            let audio = if project.picture(&clip.source).is_err() {
                " · Only audio"
            } else {
                ""
            };
            format!("{take}{pinned}{audio}")
        }
        ClipSource::Asset { .. } => "Asset".to_owned(),
    };
    Caption {
        name: source_name(project, &clip.source),
        detail,
        short_at: project.shown_end(clip).filter(|&at| Some(at) != clip.end()),
    }
}

/// How a screen reader, and a test, reads a Clip.
pub(super) fn label(clip: &Clip, caption: &Caption, rate: EditRate) -> String {
    let mut label = format!(
        "Clip {}: {}, {}",
        clip.id,
        caption.name,
        caption
            .detail
            .replace(" · Pinned", ", pinned")
            .replace(" · Only audio", ", only audio")
    );
    if let Some(at) = caption.short_at {
        label.push_str(&format!(", gap from {}", timecode::format(at, rate)));
    }
    label
}

/// A Clip in `rect`. Past where its media runs out it is left hollow: a gap.
pub(super) fn clip(ui: &Ui, rect: Rect, scale: Scale, caption: &Caption, selected: bool) {
    let visuals = ui.visuals();
    let shown = caption.short_at.map_or(rect.right(), |at| {
        scale.x(at).clamp(rect.left(), rect.right())
    });
    let body = Rect::from_min_max(rect.min, pos2(shown, rect.bottom()));
    let fill = if selected {
        visuals.selection.bg_fill
    } else {
        visuals.widgets.inactive.bg_fill
    };
    ui.painter().rect_filled(body, 3.0, fill);
    let outline = if selected {
        visuals.selection.stroke
    } else {
        visuals.widgets.noninteractive.bg_stroke
    };
    ui.painter()
        .rect_stroke(rect, 3.0, outline, StrokeKind::Inside);
    if shown < rect.right() {
        hatch(ui, Rect::from_min_max(pos2(shown, rect.top()), rect.max));
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let font = egui::TextStyle::Small.resolve(ui.style());
    let lines = [
        (&caption.name, visuals.strong_text_color()),
        (&caption.detail, visuals.text_color()),
    ];
    for (line, (text, color)) in lines.into_iter().enumerate() {
        painter.text(
            rect.min + vec2(5.0, 5.0 + line as f32 * 16.0),
            Align2::LEFT_TOP,
            text,
            font.clone(),
            color,
        );
    }
}

/// Slanted lines over `rect`, for where nothing shows.
fn hatch(ui: &Ui, rect: Rect) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let stroke = Stroke::new(1.0, ui.visuals().weak_text_color());
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        painter.line_segment(
            [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
            stroke,
        );
        x += 8.0;
    }
}

/// Where the Clip under a drag would go, and the edge being held.
pub(super) fn ghost(ui: &Ui, rect: Rect, edge: Option<f32>) {
    let stroke = ui.visuals().selection.stroke;
    ui.painter().rect_stroke(
        rect,
        3.0,
        Stroke::new(2.0, stroke.color),
        StrokeKind::Inside,
    );
    if let Some(x) = edge {
        ui.painter()
            .vline(x, rect.top() - 2.0..=rect.bottom() + 2.0, stroke);
    }
}

/// The playhead, from the ruler to the bottom lane.
pub(super) fn playhead(ui: &Ui, x: f32, top: f32, bottom: f32) {
    let color = ui.visuals().warn_fg_color;
    ui.painter().vline(x, top..=bottom, Stroke::new(1.5, color));
    ui.painter()
        .circle_filled(Pos2::new(x, top + 3.0), 3.0, color);
}
