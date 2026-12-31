//! How the Timeline is laid out and painted: where a time falls, the ruler,
//! and a Clip with what it says of itself. It decides nothing.

use egui::{Align2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use studio_core::{Clip, ClipSource, EditRate, Project, Rational, Track, TrackKind};

use crate::ruler::Scale;
use crate::timecode;

/// The height of each Track's lane, in points.
pub(super) const LANE: f32 = 44.0;
/// The width of the column that names the Tracks.
pub(super) const HEADER: f32 = 64.0;
/// How near, in points, the playhead and Clip edges catch a drag.
pub(super) const REACH: f32 = 8.0;
/// How wide, in points, the handle at each edge of a Clip is.
pub(super) const HANDLE: f32 = 6.0;

/// The box of a Clip in the lane whose top is `top`.
pub(super) fn clip_box(scale: Scale, clip: &Clip, top: f32) -> Rect {
    let left = scale.x(clip.start);
    let right = clip.end().map_or(left, |end| scale.x(end));
    Rect::from_min_max(
        pos2(left, top + 2.0),
        pos2(right.max(left + 2.0), top + LANE - 2.0),
    )
}

/// What a Clip says of itself.
pub(super) struct Caption {
    /// The name of its Shot or Asset.
    pub(super) name: String,
    /// Which Take it shows, whether it is pinned, and whether that Take has
    /// nothing for the Track: it is only audio, or has no sound.
    pub(super) detail: String,
    /// Where its media runs out, if that is short of its end.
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

/// What `clip` on `track` says of itself.
pub(super) fn caption(project: &Project, track: &Track, clip: &Clip) -> Caption {
    let kind = track.kind;
    let detail = match clip.source {
        ClipSource::Shot {
            shot, pinned_take, ..
        } => {
            let selected = project.storyboard.shot(shot).and_then(|s| s.selected_take);
            let take = pinned_take.or(selected);
            let take = take.map_or_else(|| "No Take".to_owned(), |take| format!("Take {take}"));
            let pinned = if pinned_take.is_some() {
                " · Pinned"
            } else {
                ""
            };
            // It can only come to follow one: placing one is refused.
            let lacks = match (project.media_for(kind, &clip.source), kind) {
                (Ok(_), _) => "",
                (Err(_), TrackKind::Video) => " · Only audio",
                (Err(_), TrackKind::Audio(_)) => " · No sound",
            };
            format!("{take}{pinned}{lacks}")
        }
        ClipSource::Asset { .. } => "Asset".to_owned(),
    };
    Caption {
        name: source_name(project, &clip.source),
        detail,
        short_at: project
            .media_end(kind, clip)
            .filter(|&at| Some(at) != clip.end()),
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
            .replace(" · No sound", ", no sound")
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
