//! The Cues panel: the project's Cues in order, each with its Takes and the
//! Shots it is anchored to. It draws a [`Project`] and hands back what the
//! user asked for as [`Edit`]s; it sends nothing itself.

use egui::containers::menu::{MenuButton, MenuConfig};
use egui::{
    Align, Button, Label, Layout, PopupCloseBehavior, Rect, Response, RichText, Role, Ui,
    WidgetInfo, vec2,
};
use studio_core::api::Command;
use studio_core::{Cue, CueId, FitOfCue, Project, ProjectId, Scene, Shot, ShotId};

use crate::Panel;
use crate::fit::{self, Mark};
use crate::legible;
use crate::naming::Renaming;
use crate::reach;
use crate::rows::{self, Dragging, action, draw_landing, landing};
use crate::selection::Selection;
use crate::words::how_many_takes;

/// A change the user made to the Cues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Create { name: String },
    Rename { cue: CueId, name: String },
    Reorder { cue: CueId, index: u32 },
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
                index,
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

/// What one row is drawn from.
struct Row<'a> {
    cue: &'a Cue,
    /// Which it is of how many.
    place: (usize, usize),
    /// How it fits its Shots, if there is something to say.
    mark: Option<Mark>,
}

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct CuesPanel {
    renaming: Renaming<CueId>,
    dragging: Dragging,
}

impl CuesPanel {
    /// Draws the panel for `project`, whose Cues have these `fits` and in which
    /// `selection` is selected.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        fits: &[FitOfCue],
        selection: Selection,
    ) -> Outcome {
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
                let rows: Vec<_> = (project.cues.iter().enumerate())
                    .map(|(index, cue)| {
                        let place = (index, project.cues.len());
                        let fit = fit::of(fits, cue.id);
                        let mark = fit.and_then(|fit| fit::mark(fit, project.edit_rate));
                        let row = Row { cue, place, mark };
                        (cue.id, self.cue(ui, project, row, selection, &mut out))
                    })
                    .collect();
                self.drag_and_drop(ui, &rows, &mut out);
                reach::follow(ui);
            });
        out
    }

    /// Draws one row. Returns where it is.
    fn cue(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        row: Row<'_>,
        selection: Selection,
        out: &mut Outcome,
    ) -> Rect {
        let Row { cue, place, mark } = row;
        let (index, count) = place;
        let selected = selection.owner() == Some(cue.id.into());
        let id = ui.scope_id().with(("cue", cue.id));
        let title = format!("“{}”", cue.name);
        let takes = how_many_takes(&cue.takes, cue.selected_take);
        let anchors = anchors(project, cue);
        let drawn = rows::row(ui, id, 4, selected, Some(Dragged(cue.id)), |ui| {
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
                        .extend(to.and_then(|index| reorder(cue.id, index)));
                    let shots = shots_menu(ui, project, cue, &title);
                    out.edits
                        .extend(shots.map(|shots| Edit::Anchor { cue: cue.id, shots }));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        small(ui, &takes);
                    });
                });
                ui.horizontal(|ui| {
                    if let Some(mark) = &mark {
                        let text = RichText::new(mark.text()).small();
                        // On the selection's colour that of its text is the one
                        // that can be read.
                        ui.label(match mark {
                            Mark::Misfit(_) if !selected => {
                                text.color(legible::warning(ui.visuals()))
                            }
                            _ => text,
                        });
                    }
                    small(ui, &anchors);
                });
            });
        });
        let mut label = format!("Cue {title}: {takes}, {anchors}");
        if let Some(mark) = &mark {
            label.push_str(&format!(", {}", mark.text()));
        }
        (drawn.response)
            .widget_info(|| WidgetInfo::selected(Role::ListItem, true, selected, &label));
        if drawn.response.clicked() {
            out.select = Some(Selection::Cue(cue.id));
        }
        drawn.rect
    }

    /// Follows a drag over the panel, shows where it would land, and turns
    /// its release into an edit.
    fn drag_and_drop(&mut self, ui: &mut Ui, rows: &[(CueId, Rect)], out: &mut Outcome) {
        let ctx = ui.ctx().clone();
        let Some(drag) = self.dragging.follow::<Dragged>(&ctx) else {
            return;
        };
        // What of the list is in sight.
        let area = ui.clip_rect();
        // Let go anywhere else, it is another panel's to take; egui clears
        // what nobody took.
        if !area.contains(drag.at) {
            return;
        }
        let Dragged(cue) = *drag.payload;
        let (index, line) = landing(rows, &cue, drag.at.y, area);
        if drag.released {
            egui::DragAndDrop::clear_payload(&ctx);
            if rows.get(index).is_some_and(|(id, _)| *id != cue) {
                out.edits.extend(reorder(cue, index));
            }
        } else {
            draw_landing(ui, line);
        }
    }
}

/// The Cue let go over `area` this frame, if one was, for another panel to take.
pub(crate) fn drop_target(ui: &Ui, area: Rect) -> Option<CueId> {
    rows::dropped(ui, area, |Dragged(cue)| Some(cue))
}

fn add_cue(ui: &mut Ui, project: &Project, out: &mut Outcome) {
    if action(ui, "Add Cue", "Add Cue").clicked() {
        let is_free = |name: &String| project.cues.iter().all(|cue| cue.name != *name);
        let names = (project.cues.len() + 1..).map(|number| format!("Cue {number}"));
        let name = { names }.find(is_free).unwrap_or_default();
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

fn reorder(cue: CueId, index: usize) -> Option<Edit> {
    let index = u32::try_from(index).ok()?;
    Some(Edit::Reorder { cue, index })
}

/// The Shots `cue` is anchored to, in its own order: it starts with the first
/// and ends with the last.
fn anchors(project: &Project, cue: &Cue) -> String {
    let shots = cue.anchored_shots.iter();
    let anchored = shots.filter_map(|&shot| project.storyboard.shot(shot));
    let names: Vec<_> = anchored.map(|shot| format!("“{}”", shot.name)).collect();
    if names.is_empty() {
        return "Anchored to no Shot".to_owned();
    }
    format!("Anchored to {}", names.join(", "))
}

/// The menu that moves the Cue known as `title`, at `index` of `count`, past
/// one of its neighbours. Returns where to.
fn move_menu(ui: &mut Ui, title: &str, index: usize, count: usize) -> Option<usize> {
    let (mut to, mut is_by_keyboard) = (None, false);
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
        is_by_keyboard = up.has_focus() || down.has_focus();
    });
    named(&menu, &format!("Move Cue {title}"));
    if to.is_some() && is_by_keyboard {
        // For the next step, as the menu goes with what had it.
        menu.request_focus();
    }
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
            let scenes = scenes.map(|scene| (Some(scene), &scene.shots));
            for (scene, shots) in scenes.chain([(None, &storyboard.unplaced)]) {
                if !shots.is_empty() {
                    let name = scene.map_or("Unplaced", |scene| &scene.name);
                    ui.label(RichText::new(name).strong());
                }
                for shot in shots {
                    changed = tick(ui, project, cue, shot, scene).or(changed.take());
                }
            }
            reach::follow(ui);
        });
    });
    named(&menu, &format!("Shots of Cue {title}"));
    changed
}

/// The box that anchors `cue` to `shot`, which is in `scene` or unplaced.
/// Returns all its Shots after a change: a new one goes where the Storyboard has
/// it among them, and the others stay as they are.
fn tick(
    ui: &mut Ui,
    project: &Project,
    cue: &Cue,
    shot: &Shot,
    scene: Option<&Scene>,
) -> Option<Vec<ShotId>> {
    let mut is_in = cue.anchored_shots.contains(&shot.id);
    let ticked = ui.checkbox(&mut is_in, &shot.name);
    let label = match scene {
        Some(scene) => format!("Anchor to “{}” of “{}”", shot.name, scene.name),
        None => format!("Anchor to unplaced “{}”", shot.name),
    };
    ticked.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, is_in, &label));
    ticked.changed().then(|| {
        let mut shots = cue.anchored_shots.clone();
        shots.retain(|id| *id != shot.id);
        if is_in {
            let all: Vec<ShotId> = project.storyboard.shots().map(|shot| shot.id).collect();
            let place = |id: &ShotId| all.iter().position(|other| other == id);
            let next = shots.iter().position(|id| place(id) > place(&shot.id));
            shots.insert(next.unwrap_or(shots.len()), shot.id);
        }
        shots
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
    use studio_core::{ClipId, CueFit, NodeGraph, Rational};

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

        let fit = |cue, late_by, unheard| FitOfCue {
            cue: CueId(cue),
            fit: CueFit::Known {
                clip: ClipId(1),
                shot_clip: ClipId(2),
                late_by: Rational::whole(late_by),
                unheard: Rational::whole(unheard),
            },
        };
        let fits = [fit(1, 2, 0), fit(2, 0, 2)];

        for (project, selection) in [
            (&empty, Selection::Nothing),
            (&full, Selection::Nothing),
            (&full, Selection::Cue(CueId(1))),
        ] {
            assert_legible_everywhere(|ui| {
                CuesPanel::default().show(ui, project, &fits, selection);
            });
        }
    }
}
