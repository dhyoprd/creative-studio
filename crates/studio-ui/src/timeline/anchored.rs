//! What the Timeline shows of the Shots a Cue is anchored to while a Clip of the
//! Cue is selected: which Clips are theirs, and where they end.

use egui::{Align2, Rect, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};
use studio_core::{Clip, Cue, CueFit, FitOfCue, Owner, Project, Rational};

use crate::ruler::{RULER, Scale};
use crate::selection::Selection;
use crate::{fit, timecode};

/// How long the dashes and the gaps between them are, in points.
const DASH: f32 = 5.0;
const GAP: f32 = 3.0;

/// The anchored Shots of the Cue whose Clip is selected.
#[derive(Clone, Copy)]
pub(super) struct Anchored<'a> {
    cue: &'a Cue,
    /// Which of its Shots ends last, and when, if that is known.
    end: Option<(&'a str, Rational)>,
}

impl<'a> Anchored<'a> {
    pub(super) fn of(
        project: &'a Project,
        fits: &[FitOfCue],
        selection: Selection,
    ) -> Option<Anchored<'a>> {
        let placed = selection.clip_in(project)?.source.take()?;
        let Owner::Cue(cue) = placed.owner else {
            return None;
        };
        Some(Anchored {
            cue: project.cue(cue)?,
            end: fit::of(fits, cue).and_then(|fit| end(project, fit)),
        })
    }

    /// Whether `clip` places one of the Shots.
    pub(super) fn has(self, clip: &Clip) -> bool {
        let placed = clip.source.take();
        let shot = placed.and_then(|placed| placed.owner.shot());
        shot.is_some_and(|shot| self.cue.anchored_shots.contains(&shot))
    }

    /// Marks where the Shots end, across the lanes and the ruler in `area`.
    pub(super) fn show_end(self, ui: &mut Ui, project: &Project, scale: Scale, area: Rect) {
        let Some((name, end)) = self.end else { return };
        let x = scale.x(end);
        let stroke = Stroke::new(1.5, ui.visuals().strong_text_color());
        let down = [pos2(x, area.top()), pos2(x, area.bottom())];
        ui.painter()
            .extend(Shape::dashed_line(&down, stroke, DASH, GAP));

        let font = egui::TextStyle::Small.resolve(ui.style());
        let text = format!("“{name}” ends");
        let colour = ui.visuals().strong_text_color();
        let text = ui.painter().layout_no_wrap(text, font, colour);
        let at = pos2(x + 4.0, area.top() + RULER / 2.0);
        let flag = Align2::LEFT_CENTER.anchor_size(at, text.size());
        // Over the ruler's own times.
        let behind = flag.expand2(vec2(3.0, 1.0));
        ui.painter()
            .rect_filled(behind, 2.0, ui.visuals().panel_fill);
        ui.painter().galley(flag.min, text, colour);

        let at = timecode::format(end, project.edit_rate);
        let label = format!("The anchored Shots end at {at}, with “{name}”");
        let response = ui.interact(behind, ui.scope_id().with("anchored end"), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
        response.on_hover_text(label);
    }
}

fn end(project: &Project, fit: CueFit) -> Option<(&str, Rational)> {
    let CueFit::Known { shot_clip, .. } = fit else {
        return None;
    };
    let (track, clip) = project.timeline.clip(shot_clip)?;
    let kind = project.timeline.track(track).ok()?.kind;
    let shot = project.owned(clip.source.take()?.owner).ok()?;
    Some((shot.name, project.media_end(kind, clip)?))
}

/// A dashed outline within `rect`.
pub(super) fn outline(ui: &Ui, rect: Rect) {
    let rect = rect.shrink(1.0);
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    let stroke = Stroke::new(2.0, ui.visuals().selection.stroke.color);
    ui.painter()
        .extend(Shape::dashed_line(&corners, stroke, DASH, GAP));
}
