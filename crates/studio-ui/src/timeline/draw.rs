//! How the Timeline is laid out and painted: where a time falls, the ruler,
//! and a Clip with what it says of itself. It decides nothing.

use egui::{Align2, Color32, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use studio_core::{Clip, ClipId, ClipSource, EditRate, Project, Rational, Track, TrackKind};

use crate::fit::{self, Said};
use crate::ruler::Scale;
use crate::timecode;

/// How high a lane of video is, in points.
const VIDEO_LANE: f32 = 44.0;
/// And one of audio, which has a waveform under the words on its Clips.
const AUDIO_LANE: f32 = 72.0;
/// The space between the edge of a Clip and the words on it.
const PAD: f32 = 5.0;
/// The height of a line of them.
const LINE: f32 = 16.0;
/// How wide the mark of a linked Clip is, and the least width of a Clip that
/// has room for it.
const LINK: f32 = 14.0;
const LINK_ROOM: f32 = 24.0;
/// How wide the mark of a Cue that doesn't fit is.
const FLAG: f32 = 9.0;
/// How high it is on a Clip too narrow for that, across the top of it.
const NARROW_FLAG: f32 = 4.0;
/// How long the dashes and the gaps between them are.
pub(super) const DASH: f32 = 5.0;
pub(super) const GAP: f32 = 3.0;
/// How near, in points, the playhead and Clip edges catch a drag.
pub(super) const REACH: f32 = 8.0;
/// How wide, in points, the handle at each edge of a Clip is.
pub(super) const HANDLE: f32 = 6.0;

/// How high the lane of a Track of `kind` is, in points.
pub(super) fn lane_height(kind: TrackKind) -> f32 {
    match kind {
        TrackKind::Video => VIDEO_LANE,
        TrackKind::Audio(_) => AUDIO_LANE,
    }
}

/// The box of a Clip in `lane`.
pub(super) fn clip_box(scale: Scale, clip: &Clip, lane: Rect) -> Rect {
    let left = scale.x(clip.start);
    let right = clip.end().map_or(left, |end| scale.x(end));
    Rect::from_min_max(
        pos2(left, lane.top() + 2.0),
        pos2(right.max(left + 2.0), lane.bottom() - 2.0),
    )
}

/// What a Clip says of itself.
pub(super) struct Caption {
    /// The name of its Shot or Asset.
    pub(super) name: String,
    /// Which Take it shows, if it is of a Shot.
    media: String,
    /// Whether it is pinned, whether that Take has nothing for the Track, as it is
    /// only audio or has no sound, and what is cut off of it.
    notes: Vec<String>,
    /// Why the Cue it places doesn't fit its Shots, if so.
    misfit: Option<String>,
    /// The selected Clip, if it is of a Cue that is anchored to the Shot of this
    /// one.
    anchored_to: Option<ClipId>,
    /// The Clip it is linked with.
    linked: Option<ClipId>,
    /// There is nothing to show, or to be heard.
    is_empty: bool,
    /// Where its media runs out, if that is short of its end.
    short_at: Option<Rational>,
}

impl Caption {
    pub(super) fn misfit(&self) -> Option<&str> {
        self.misfit.as_deref()
    }
}

/// What a Clip says of others: the Shots its Cue is to fit, and the selected Cue
/// that is anchored to its Shot.
pub(super) struct Beside {
    pub(super) said: Said,
    pub(super) anchored_to: Option<ClipId>,
}

/// How a Clip stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Highlight {
    None,
    /// The Clip linked with it is selected.
    Linked,
    Selected,
}

/// The name of the Shot, Cue or Asset a Clip places.
pub(crate) fn source_name(project: &Project, source: &ClipSource) -> String {
    match *source {
        ClipSource::Shot { shot, .. } => project
            .storyboard
            .shot(shot)
            .map_or_else(|| format!("Shot {shot}"), |shot| shot.name.clone()),
        ClipSource::Cue { cue, .. } => project
            .cue(cue)
            .map_or_else(|| format!("Cue {cue}"), |cue| cue.name.clone()),
        ClipSource::Asset { asset } => project
            .assets
            .iter()
            .find(|a| a.id == asset)
            .map_or_else(|| format!("Asset {asset}"), |a| a.name.clone()),
    }
}

/// What `clip` on `track` says of itself.
pub(super) fn caption(project: &Project, track: &Track, clip: &Clip, beside: Beside) -> Caption {
    let kind = track.kind;
    let mut notes = Vec::new();
    let found = project.media_for(kind, &clip.source);
    let media = match clip.source.take() {
        Some(placed) => {
            let owned = project.owned(placed.owner).ok();
            let selected = owned.and_then(|owned| owned.selected_take);
            let take = placed.pinned_take.or(selected);
            if placed.pinned_take.is_some() {
                notes.push("Pinned".to_owned());
            }
            take.map_or_else(|| "No Take".to_owned(), |take| format!("Take {take}"))
        }
        None => "Asset".to_owned(),
    };
    // It can only come to be so: placing one is refused.
    match (&found, kind) {
        (Ok(_), _) => {}
        (Err(_), TrackKind::Video) => notes.push("Only audio".to_owned()),
        (Err(_), TrackKind::Audio(_)) => notes.push("No sound".to_owned()),
    }
    let Said { misfit, cut_off } = beside.said;
    notes.extend(cut_off);
    Caption {
        name: source_name(project, &clip.source),
        media,
        notes,
        misfit,
        anchored_to: beside.anchored_to,
        linked: clip.linked,
        is_empty: !matches!(found, Ok(Some(_))),
        short_at: project
            .media_end(kind, clip)
            .filter(|&at| Some(at) != clip.end()),
    }
}

/// How a screen reader, and a test, reads a Clip.
pub(super) fn label(clip: &Clip, caption: &Caption, rate: EditRate) -> String {
    let mut label = format!("Clip {}: {}, {}", clip.id, caption.name, caption.media);
    for note in &caption.notes {
        label.push_str(&format!(", {}", note.to_lowercase()));
    }
    if let Some(misfit) = &caption.misfit {
        label.push_str(&format!(", {misfit}"));
    }
    if let Some(cue) = caption.anchored_to {
        label.push_str(&format!(", Clip {cue} is anchored to it"));
    }
    if let Some(linked) = caption.linked {
        label.push_str(&format!(", linked with Clip {linked}"));
    }
    if let Some(at) = caption.short_at {
        label.push_str(&format!(", gap from {}", timecode::format(at, rate)));
    }
    label
}

/// A Clip in `rect`. Past where its media runs out it is left hollow: a gap, as
/// all of it is without a Take. Returns the part that isn't.
pub(super) fn clip(
    ui: &Ui,
    rect: Rect,
    scale: Scale,
    caption: &Caption,
    highlight: Highlight,
) -> Rect {
    let visuals = ui.visuals();
    let runs_out = match (caption.is_empty, caption.short_at) {
        (true, _) => rect.left(),
        (false, Some(at)) => scale.x(at).clamp(rect.left(), rect.right()),
        (false, None) => rect.right(),
    };
    let body = rect.with_max_x(runs_out);
    let (fill, outline) = match highlight {
        Highlight::Selected => (visuals.selection.bg_fill, visuals.selection.stroke),
        Highlight::Linked => (
            visuals.widgets.inactive.bg_fill,
            Stroke::new(2.0, visuals.selection.stroke.color),
        ),
        Highlight::None => (
            visuals.widgets.inactive.bg_fill,
            visuals.widgets.noninteractive.bg_stroke,
        ),
    };
    ui.painter().rect_filled(body, 3.0, fill);
    ui.painter()
        .rect_stroke(rect, 3.0, outline, StrokeKind::Inside);
    if runs_out < rect.right() {
        hatch(ui, rect.with_min_x(runs_out));
    }
    if caption.anchored_to.is_some() {
        // Inside the outline of a linked Clip, which it may be too.
        let inset = if highlight == Highlight::Linked {
            4.0
        } else {
            1.0
        };
        dashes(ui, rect.shrink(inset));
    }
    let is_selected = highlight == Highlight::Selected;
    let mut room = rect;
    if caption.misfit.is_some() {
        let colour = fit::colour(visuals, is_selected);
        if room.width() >= FLAG + PAD {
            room.max.x -= FLAG + PAD;
            flag(ui, pos2(room.right(), rect.top() + PAD), colour);
        } else {
            let top = rect.with_max_y(rect.top() + NARROW_FLAG);
            ui.painter().rect_filled(top, 0.0, colour);
        }
    }
    if caption.linked.is_some() && room.width() >= LINK_ROOM {
        room.max.x -= LINK + PAD;
        link(ui, pos2(room.right() + LINK / 2.0, rect.top() + PAD + 4.0));
    }
    words(ui, room, caption, is_selected);
    body
}

/// What a Clip says of itself, in as much of `room` as that takes.
fn words(ui: &Ui, room: Rect, caption: &Caption, is_selected: bool) {
    let painter = ui.painter().with_clip_rect(room.intersect(ui.clip_rect()));
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut detail = caption.media.clone();
    for note in &caption.notes {
        detail.push_str(&format!(" · {note}"));
    }
    let write = |at: Pos2, text: &str, colour| {
        let drawn = painter.text(at, Align2::LEFT_TOP, text, font.clone(), colour);
        drawn.right_top()
    };
    let at = room.min + vec2(PAD, PAD);
    write(at, &caption.name, ui.visuals().strong_text_color());
    let mut at = at + vec2(0.0, LINE);
    let plain = match is_selected {
        // Grey is hard to read on the selection's colour.
        true => ui.visuals().selection.stroke.color,
        false => ui.visuals().widgets.inactive.text_color(),
    };
    if let Some(misfit) = &caption.misfit {
        at = write(at, misfit, fit::colour(ui.visuals(), is_selected));
        at = write(at, " · ", plain);
    }
    write(at, &detail, plain);
}

/// The room for a waveform in the `body` of a Clip: under the words.
pub(super) fn under_words(body: Rect) -> Rect {
    let top = body.top() + PAD + 2.0 * LINE;
    Rect::from_min_max(pos2(body.left(), top), body.max - vec2(0.0, 1.0))
}

/// A triangle that stands on its base, whose left top corner is `at`.
fn flag(ui: &Ui, at: Pos2, colour: Color32) {
    let corners = [vec2(FLAG / 2.0, 0.0), vec2(FLAG, FLAG), vec2(0.0, FLAG)];
    let corners = corners.map(|corner| at + corner).to_vec();
    ui.painter()
        .add(Shape::convex_polygon(corners, colour, Stroke::NONE));
}

/// Two links of a chain, in the middle of which is `centre`.
fn link(ui: &Ui, centre: Pos2) {
    let stroke = Stroke::new(1.5, ui.visuals().strong_text_color());
    for side in [-1.0, 1.0] {
        let ring = Rect::from_center_size(
            centre + vec2(side * LINK * 0.2, 0.0),
            vec2(LINK * 0.6, LINK * 0.45),
        );
        ui.painter()
            .rect_stroke(ring, LINK * 0.22, stroke, StrokeKind::Inside);
    }
}

/// A dashed outline within `rect`, in as much of it as is in sight.
fn dashes(ui: &Ui, rect: Rect) {
    let seen = ui.clip_rect();
    // By whole dashes, so that they stay in place while it scrolls.
    let hidden = ((seen.left() - rect.left()) / (DASH + GAP))
        .floor()
        .max(0.0);
    let left = rect.left() + hidden * (DASH + GAP);
    let right = rect.right().min(seen.right() + DASH);
    let stroke = Stroke::new(2.0, ui.visuals().selection.stroke.color);
    let line = |from, to| {
        ui.painter()
            .extend(Shape::dashed_line(&[from, to], stroke, DASH, GAP));
    };
    for y in [rect.top(), rect.bottom()] {
        if left < right {
            line(pos2(left, y), pos2(right, y));
        }
    }
    for x in [rect.left(), rect.right()] {
        line(pos2(x, rect.top()), pos2(x, rect.bottom()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legible::tests::assert_legible_everywhere;

    #[test]
    fn what_a_clip_says_is_legible() {
        let caption = Caption {
            name: "Narration".to_owned(),
            media: "Take 1".to_owned(),
            notes: vec!["Last 2.0 s not heard".to_owned()],
            misfit: Some("Too long by 2.0 s".to_owned()),
            anchored_to: None,
            linked: None,
            is_empty: false,
            short_at: None,
        };
        for highlight in [Highlight::None, Highlight::Linked, Highlight::Selected] {
            assert_legible_everywhere(|ui| {
                let scale = Scale {
                    left: 0.0,
                    pixels_per_second: 96.0,
                };
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(300.0, AUDIO_LANE));
                clip(ui, rect, scale, &caption, highlight);
            });
        }
    }
}
