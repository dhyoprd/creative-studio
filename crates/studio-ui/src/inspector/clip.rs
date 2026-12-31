//! The Inspector's account of the selected Clip: its times in timecode and
//! the Take it is pinned to. Its changes are the Timeline's own.

use egui::{RichText, Role, Ui, WidgetInfo};
use studio_core::{Clip, ClipId, ClipSource, Project, Rational, Shot, TakeId};

use super::{InspectorPanel, Outcome};
use crate::drafts::Entry;
use crate::{timecode, timeline};

impl InspectorPanel {
    /// The selected Clip: where it starts, what stretch of its source it
    /// shows and, for a Shot's, the Take it is pinned to.
    pub(super) fn clip(&mut self, ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
        let shot = match clip.source {
            ClipSource::Shot {
                shot, pinned_take, ..
            } => project
                .storyboard
                .shot(shot)
                .map(|shot| (shot, pinned_take)),
            ClipSource::Asset { .. } => None,
        };
        let name = timeline::source_name(project, &clip.source);
        ui.label(RichText::new(format!("Clip {} · {name}", clip.id)).strong());
        let start = self.time(ui, project, clip.id, "Start", clip.start, out);
        if let Some(start) = start {
            out.timeline.push(timeline::Edit::Move {
                clip: clip.id,
                track: None,
                start,
            });
        }
        let in_point = self.time(ui, project, clip.id, "In", clip.in_point, out);
        let out_point = self.time(ui, project, clip.id, "Out", clip.out_point, out);
        if in_point.is_some() || out_point.is_some() {
            out.timeline.push(timeline::Edit::Trim {
                clip: clip.id,
                in_point: in_point.unwrap_or(clip.in_point),
                out_point: out_point.unwrap_or(clip.out_point),
            });
        }
        if let Some((shot, pinned)) = shot {
            take_menu(ui, shot, clip.id, pinned, out);
        }
    }

    /// A box holding one of the Clip's times as timecode. Returns the time
    /// typed, once the box lets go, if it names another one.
    fn time(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        clip: ClipId,
        name: &str,
        current: Rational,
        out: &mut Outcome,
    ) -> Option<Rational> {
        ui.label(name);
        let id = ui.make_persistent_id(("clip", clip, name));
        let shown = timecode::format(current, project.edit_rate);
        let label = format!("Clip {}", name.to_lowercase());
        let typed = self.drafts.text_box(ui, id, &label, &shown, Entry::Value)?;
        let parsed = timecode::parse(&typed, project.edit_rate);
        if parsed.is_none() {
            out.refused = Some(format!(
                "{name}: “{}” is not a timecode: write it like 00:00:02:12.",
                typed.trim()
            ));
        }
        parsed
    }
}

/// The menu that pins a Clip to one of its Shot's Takes, or lets it follow
/// the selected one.
fn take_menu(ui: &mut Ui, shot: &Shot, clip: ClipId, pinned: Option<TakeId>, out: &mut Outcome) {
    const FOLLOWS: &str = "Follows the selected Take";
    ui.label("Take");
    let shown = pinned.map_or(FOLLOWS.to_owned(), |take| format!("Pinned to Take {take}"));
    let menu = egui::ComboBox::from_id_salt(("clip take", clip))
        .selected_text(shown)
        .show_ui(ui, |ui| {
            let takes = shot.takes.iter().rev().map(|take| Some(take.id));
            for take in std::iter::once(None).chain(takes) {
                let text = take.map_or(FOLLOWS.to_owned(), |take| format!("Pin to Take {take}"));
                let item = ui.selectable_label(take == pinned, &text);
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, text.clone()));
                if item.clicked() && take != pinned {
                    out.timeline.push(timeline::Edit::Pin { clip, take });
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Clip Take"));
}
