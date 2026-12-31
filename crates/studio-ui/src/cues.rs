//! The Cues panel: the project's Cues in order, each with its Takes and the
//! Shots it is anchored to. It draws a [`Project`] and hands back what the
//! user asked for as [`Edit`]s; it sends nothing itself.

use egui::containers::menu::{MenuButton, MenuConfig};
use egui::{
    Align, Button, Label, Layout, PopupCloseBehavior, Rect, Response, RichText, Role, Ui,
    WidgetInfo, vec2,
};
use studio_core::api::Command;
use studio_core::{Cue, CueId, Project, ProjectId, Shot, ShotId};

use crate::Panel;
use crate::naming::Renaming;
use crate::reach;
use crate::rows::{Dragging, action, row, slot};
use crate::selection::Selection;
use crate::words::how_many_takes;

/// A change the user made to the Cues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Create { name: String },
    Rename { cue: CueId, name: String },
    Reorder { cue: CueId, index: usize },
    Delete(CueId),
    Anchor { cue: CueId, shots: Vec<ShotId> },
}

impl Edit {
    /// The API command that makes this change to `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Edit::Create { name } => Command::CreateCue {
                project,
                name,
                index: None,
            },
            Edit::Rename { cue, name } => Command::RenameCue { project, cue, name },
            Edit::Reorder { cue, index } => Command::ReorderCue {
                project,
                cue,
                // Past that it is out of range, which the engine says.
                index: u32::try_from(index).unwrap_or(u32::MAX),
            },
            Edit::Delete(cue) => Command::DeleteCue { project, cue },
            Edit::Anchor { cue, shots } => Command::SetAnchoredShots {
                project,
                cue,
                shots,
            },
        }
    }
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) edits: Vec<Edit>,
    pub(crate) select: Option<Selection>,
}

/// The Cue whose row is being dragged.
#[derive(Debug, Clone, Copy)]
struct Dragged(CueId);

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct CuesPanel {
    renaming: Renaming<CueId>,
    dragging: Dragging,
}

impl CuesPanel {
    /// Draws the panel for `project`, in which `selection` is selected.
    pub(crate) fn show(&mut self, ui: &mut Ui, project: &Project, selection: Selection) -> Outcome {
        let mut out = Outcome::default();
        ui.style_mut().interaction.selectable_labels = false;
        if project.cues.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 4.0);
                ui.heading(Panel::Cues.empty_heading());
                ui.label(
                    "A Cue is audio that belongs to no single Shot, such as Narration or music. \
                     Add one, then build its Node Graph and Run it.",
                );
                ui.add_space(8.0);
                add_cue(ui, project, &mut out);
            });
            return out;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                add_cue(ui, project, &mut out);
                ui.add_space(4.0);
                let area = ui.available_rect_before_wrap();
                let rows: Vec<_> = (project.cues.iter().enumerate())
                    .map(|(index, cue)| {
                        let place = (index, project.cues.len());
                        (
                            cue.id,
                            self.cue(ui, project, cue, place, selection, &mut out),
                        )
                    })
                    .collect();
                self.drag_and_drop(ui, &rows, area, &mut out);
                reach::follow(ui);
            });
        out
    }

    /// The row of `cue`, which is at `index` of `count`. Returns where it is.
    fn cue(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        cue: &Cue,
        (index, count): (usize, usize),
        selection: Selection,
        out: &mut Outcome,
    ) -> Rect {
        let selected = selection.owner() == Some(cue.id.into());
        let id = ui.scope_id().with(("cue", cue.id));
        let title = format!("“{}”", cue.name);
        let takes = how_many_takes(&cue.takes, cue.selected_take);
        let anchors = anchors(project, cue);
        let drawn = row(ui, id, 4, selected, Some(Dragged(cue.id)), |ui| {
            // A click on Rename is over before its text box takes focus.
            let renaming = self.renaming.is_of(&cue.id);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                line(ui, |ui| {
                    if action(ui, "Delete", &format!("Delete Cue {title}")).clicked() {
                        out.edits.push(Edit::Delete(cue.id));
                    }
                    if action(ui, "Rename", &format!("Rename Cue {title}")).clicked() {
                        self.renaming.start(cue.id, &cue.name);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if !renaming {
                            ui.add(Label::new(&cue.name).truncate());
                        } else if let Some(name) =
                            (self.renaming).name_box(ui, &cue.id, &cue.name, |_| Ok(()))
                        {
                            out.edits.push(Edit::Rename { cue: cue.id, name });
                        }
                    });
                });
                line(ui, |ui| {
                    let to = move_menu(ui, &title, index, count);
                    out.edits
                        .extend(to.map(|index| Edit::Reorder { cue: cue.id, index }));
                    let shots = shots_menu(ui, project, cue, &title);
                    out.edits
                        .extend(shots.map(|shots| Edit::Anchor { cue: cue.id, shots }));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        small(ui, &takes);
                    });
                });
                small(ui, &anchors);
            });
        });
        let label = format!("Cue {title}: {takes}, {anchors}");
        (drawn.response)
            .widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &label));
        if drawn.response.clicked() {
            out.select = Some(Selection::Cue(cue.id));
        }
        drawn.rect
    }

    /// Follows a drag over the panel, shows where it would land, and turns
    /// its release into an edit.
    fn drag_and_drop(
        &mut self,
        ui: &mut Ui,
        rows: &[(CueId, Rect)],
        area: Rect,
        out: &mut Outcome,
    ) {
        let ctx = ui.ctx().clone();
        let Some(drag) = self.dragging.follow::<Dragged>(&ctx) else {
            return;
        };
        // Let go anywhere else, it is another panel's to take; egui clears
        // what nobody took.
        if !area.contains(drag.at) {
            return;
        }
        let Dragged(cue) = *drag.payload;
        let others = rows.iter().filter(|(id, _)| *id != cue);
        let others: Vec<&Rect> = others.map(|(_, rect)| rect).collect();
        let (index, line) = slot(&others, drag.at.y, area);
        if drag.released {
            egui::DragAndDrop::clear_payload(&ctx);
            if rows.get(index).is_some_and(|(id, _)| *id != cue) {
                out.edits.push(Edit::Reorder { cue, index });
            }
        } else {
            ui.painter()
                .rect_filled(line, 1.0, ui.visuals().selection.stroke.color);
        }
    }
}

fn add_cue(ui: &mut Ui, project: &Project, out: &mut Outcome) {
    if action(ui, "Add Cue", "Add Cue").clicked() {
        let name = format!("Cue {}", project.cues.len() + 1);
        out.edits.push(Edit::Create { name });
    }
}

/// A line of a row: its buttons take their room first, from the right, and the
/// text the rest.
fn line(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
    let layout = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(size, layout, contents);
}

/// A line of small text, cut off where it has no room.
fn small(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).small().weak()).truncate());
}

/// The Shots `cue` is anchored to, in the order of the Storyboard.
fn anchors(project: &Project, cue: &Cue) -> String {
    let shots = project.storyboard.shots();
    let anchored = shots.filter(|shot| cue.anchored_shots.contains(&shot.id));
    let names: Vec<_> = anchored.map(|shot| format!("“{}”", shot.name)).collect();
    if names.is_empty() {
        return "Anchored to no Shot".to_owned();
    }
    format!("Anchored to {}", names.join(", "))
}

/// The menu that moves the Cue known as `title`, at `index` of `count`, past
/// one of its neighbours. Returns where to.
fn move_menu(ui: &mut Ui, title: &str, index: usize, count: usize) -> Option<usize> {
    let mut to = None;
    let button = MenuButton::from_button(Button::new("Move").small());
    let (menu, _) = button.ui(ui, |ui| {
        let up = ui.add_enabled(index > 0, Button::new("Up"));
        if up.clicked() {
            to = Some(index - 1);
        }
        let down = ui.add_enabled(index + 1 < count, Button::new("Down"));
        if down.clicked() {
            to = Some(index + 1);
        }
    });
    named(&menu, &format!("Move Cue {title}"));
    to
}

/// The menu that ticks the Shots `cue`, known as `title`, is anchored to.
/// Returns them after a change.
fn shots_menu(ui: &mut Ui, project: &Project, cue: &Cue, title: &str) -> Option<Vec<ShotId>> {
    let mut changed = None;
    // It stays open for whoever wants to tick several.
    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let button = MenuButton::from_button(Button::new("Shots").small()).config(config);
    let (menu, _) = button.ui(ui, |ui| {
        ui.weak("Anchor it to…");
        egui::ScrollArea::vertical().show(ui, |ui| {
            let storyboard = &project.storyboard;
            if storyboard.shots().next().is_none() {
                ui.label("There are no Shots yet");
            }
            let scenes = storyboard.scenes.iter();
            let scenes = scenes.map(|scene| (&*scene.name, &scene.shots));
            for (name, shots) in scenes.chain([("Unplaced", &storyboard.unplaced)]) {
                if !shots.is_empty() {
                    ui.label(RichText::new(name).strong());
                }
                for shot in shots {
                    changed = tick(ui, project, cue, shot, name).or(changed.take());
                }
            }
        });
    });
    named(&menu, &format!("Shots of Cue {title}"));
    changed
}

/// The box that anchors `cue` to `shot`, which is listed under `scene`.
/// Returns all its Shots after a change, in the order of the Storyboard.
fn tick(
    ui: &mut Ui,
    project: &Project,
    cue: &Cue,
    shot: &Shot,
    scene: &str,
) -> Option<Vec<ShotId>> {
    let mut is_in = cue.anchored_shots.contains(&shot.id);
    let ticked = ui.checkbox(&mut is_in, &shot.name);
    let label = format!("Anchor to “{}” of “{scene}”", shot.name);
    ticked.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, is_in, &label));
    ticked.changed().then(|| {
        let shots = project.storyboard.shots().map(|shot| shot.id);
        let stays = |id: &ShotId| match *id == shot.id {
            true => is_in,
            false => cue.anchored_shots.contains(id),
        };
        shots.filter(stays).collect()
    })
}

/// Tells a screen reader, and a test, `button` from the same on another row.
fn named(button: &Response, label: &str) {
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;
    use studio_core::NodeGraph;

    #[test]
    fn every_text_is_legible() {
        let empty = project();
        let mut full = project();
        full.cues = [1, 2]
            .map(|id| Cue {
                id: CueId(id),
                name: format!("Cue {id}"),
                anchored_shots: Vec::new(),
                graph: NodeGraph::default(),
                takes: Vec::new(),
                selected_take: None,
            })
            .into();

        for (project, selection) in [
            (&empty, Selection::Nothing),
            (&full, Selection::Nothing),
            (&full, Selection::Cue(CueId(1))),
        ] {
            assert_legible_everywhere(|ui| {
                CuesPanel::default().show(ui, project, selection);
            });
        }
    }
}
