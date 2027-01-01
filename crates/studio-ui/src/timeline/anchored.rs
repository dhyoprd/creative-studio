//! What the Timeline shows of the Shots a Cue is anchored to while a Clip of the
//! Cue is selected: which Clips are theirs, and where they end.

use egui::{Align2, Rect, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};
use studio_core::{Clip, Cue, Owner, Project, Rational};

use super::draw::{DASH, GAP};
use crate::ruler::{RULER, Scale};
use crate::selection::Selection;
use crate::timecode;

/// The anchored Shots of the Cue whose Clip is selected.
#[derive(Clone, Copy)]
pub(super) struct Anchored<'a> {
    cue: &'a Cue,
    /// Its last Shot and when that ends, if it is on the Timeline.
    end: Option<(&'a str, Rational)>,
}

impl<'a> Anchored<'a> {
    pub(super) fn of(project: &'a Project, selection: Selection) -> Option<Anchored<'a>> {
        let placed = selection.clip_in(project)?.source.take()?;
        let Owner::Cue(cue) = placed.owner else {
            return None;
        };
        let cue = project.cue(cue)?;
        let end = project.anchored_end(cue).and_then(|(shot, end)| {
            let name = &*project.storyboard.shot(shot)?.name;
            Some((name, end))
        });
        Some(Anchored { cue, end })
    }

    /// Whether `clip` places one of the Shots.
    pub(super) fn has(self, clip: &Clip) -> bool {
        let placed = clip.source.take();
        let shot = placed.and_then(|placed| placed.owner.shot());
        shot.is_some_and(|shot| self.cue.anchored_shots.contains(&shot))
    }

    /// Marks where the last of the Shots ends, across the lanes and the ruler in `area`.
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
