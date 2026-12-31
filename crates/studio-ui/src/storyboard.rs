//! The Storyboard panel: the project's Script, its ordered Scenes with their
//! ordered Shots, and the unplaced Shots. It draws a [`Project`] and hands
//! back what the user asked for as [`Edit`]s; it sends nothing itself.

use egui::{
    Align, Color32, Id, Label, Layout, Pos2, Rect, Response, RichText, Role, Sense, TextEdit, Ui,
    UiBuilder, WidgetInfo, vec2,
};
use studio_core::api::Command;
use studio_core::{Project, ProjectId, Scene, SceneId, Shot, ShotId};

use crate::legible;
use crate::reach;
use crate::selection::Selection;

/// A change the user made to the Storyboard or the Script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    SetScript(String),
    CreateScene {
        name: String,
    },
    RenameScene {
        scene: SceneId,
        name: String,
    },
    ReorderScene {
        scene: SceneId,
        index: u32,
    },
    DeleteScene(SceneId),
    CreateShot {
        name: String,
        scene: Option<SceneId>,
    },
    RenameShot {
        shot: ShotId,
        name: String,
    },
    MoveShot {
        shot: ShotId,
        scene: Option<SceneId>,
        index: u32,
    },
    DeleteShot(ShotId),
}

impl Edit {
    /// The API command that makes this change to `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Edit::SetScript(script) => Command::SetScript { project, script },
            Edit::CreateScene { name } => Command::CreateScene {
                project,
                name,
                index: None,
            },
            Edit::RenameScene { scene, name } => Command::RenameScene {
                project,
                scene,
                name,
            },
            Edit::ReorderScene { scene, index } => Command::ReorderScene {
                project,
                scene,
                index,
            },
            Edit::DeleteScene(scene) => Command::DeleteScene { project, scene },
            Edit::CreateShot { name, scene } => Command::CreateShot {
                project,
                name,
                scene,
                index: None,
            },
            Edit::RenameShot { shot, name } => Command::RenameShot {
                project,
                shot,
                name,
            },
            Edit::MoveShot { shot, scene, index } => Command::MoveShot {
                project,
                shot,
                scene,
                index: Some(index),
            },
            Edit::DeleteShot(shot) => Command::DeleteShot { project, shot },
        }
    }
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) edits: Vec<Edit>,
    pub(crate) select: Option<Selection>,
}

/// What is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dragged {
    Scene(SceneId),
    Shot(ShotId),
}

/// What a name being typed belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Scene(SceneId),
    Shot(ShotId),
}

#[derive(Debug)]
struct Renaming {
    of: Named,
    text: String,
    /// The text box has not taken focus yet.
    fresh: bool,
}

/// Where the rows of one list of Shots were drawn this frame.
#[derive(Debug)]
struct ShotList {
    scene: Option<SceneId>,
    /// Everything the list owns: its Scene's frame, or the unplaced area.
    area: Rect,
    rows: Vec<(ShotId, Rect)>,
}

/// Where everything was drawn this frame, which is what a drop is aimed at.
#[derive(Debug, Default)]
struct Geometry {
    scenes: Vec<(SceneId, Rect)>,
    lists: Vec<ShotList>,
}

/// Where a drop would put what is dragged.
#[derive(Debug, PartialEq)]
enum Landing {
    Scene {
        scene: SceneId,
        index: usize,
        line: Rect,
    },
    Shot {
        shot: ShotId,
        scene: Option<SceneId>,
        index: usize,
        line: Rect,
    },
}

impl Landing {
    fn line(&self) -> Rect {
        match self {
            Landing::Scene { line, .. } | Landing::Shot { line, .. } => *line,
        }
    }
}

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct StoryboardPanel {
    renaming: Option<Renaming>,
    /// The Script as typed, until the text box lets go of focus.
    script: Option<String>,
    /// Where the pointer last was while dragging, for a release that
    /// carries no position.
    pointer: Option<Pos2>,
}

impl StoryboardPanel {
    /// The Script as typed but not yet sent, taken for sending.
    pub(crate) fn take_script_draft(&mut self) -> Option<String> {
        self.script.take()
    }

    /// Draws the panel for `project`, in which `selection` is selected.
    pub(crate) fn show(&mut self, ui: &mut Ui, project: &Project, selection: Selection) -> Outcome {
        let mut out = Outcome::default();
        ui.style_mut().interaction.selectable_labels = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.script(ui, project, &mut out);
                ui.add_space(6.0);
                let mut layout = Geometry::default();
                self.scenes(ui, project, selection, &mut out, &mut layout);
                ui.add_space(6.0);
                self.unplaced(ui, project, selection, &mut out, &mut layout);
                self.drag_and_drop(ui, project, &layout, &mut out);
                reach::follow(ui);
            });
        out
    }

    fn script(&mut self, ui: &mut Ui, project: &Project, out: &mut Outcome) {
        ui.label(RichText::new("Script").strong());
        let mut text = self
            .script
            .clone()
            .unwrap_or_else(|| project.script.clone());
        let response = ui.add(
            TextEdit::multiline(&mut text)
                .id_salt("script")
                .hint_text("Write or paste the Script")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        if response.changed() {
            self.script = Some(text);
        }
        if response.lost_focus()
            && let Some(typed) = self.script.take()
            && typed != project.script
        {
            out.edits.push(Edit::SetScript(typed));
        }
    }

    fn scenes(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selection: Selection,
        out: &mut Outcome,
        layout: &mut Geometry,
    ) {
        ui.horizontal(|ui| {
            ui.heading("Scenes");
            let name = format!("Scene {}", project.storyboard.scenes.len() + 1);
            if action(ui, "Add Scene", "Add Scene").clicked() {
                out.edits.push(Edit::CreateScene { name });
            }
        });
        if project.storyboard.scenes.is_empty() {
            ui.weak("No Scenes yet. Add one to start planning.");
        }
        for scene in &project.storyboard.scenes {
            let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.scene_header(ui, scene, selection, out);
                let rows = self.shots(ui, &scene.shots, selection, out);
                if scene.shots.is_empty() {
                    ui.weak("No Shots yet");
                }
                rows
            });
            layout.scenes.push((scene.id, frame.response.rect));
            layout.lists.push(ShotList {
                scene: Some(scene.id),
                area: frame.response.rect,
                rows: frame.inner,
            });
            ui.add_space(4.0);
        }
    }

    fn scene_header(
        &mut self,
        ui: &mut Ui,
        scene: &Scene,
        selection: Selection,
        out: &mut Outcome,
    ) {
        let selected = selection == Selection::Scene(scene.id);
        let id = ui.scope_id().with(("scene", scene.id));
        row(ui, id, 1, selected, Some(Dragged::Scene(scene.id)), |ui| {
            // A click on Rename is over before its text box takes focus.
            let renaming = self.is_renaming(Named::Scene(scene.id));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let title = format!("“{}”", scene.name);
                if action(ui, "Delete", &format!("Delete Scene {title}")).clicked() {
                    out.edits.push(Edit::DeleteScene(scene.id));
                }
                if action(ui, "Rename", &format!("Rename Scene {title}")).clicked() {
                    self.start_renaming(Named::Scene(scene.id), &scene.name);
                }
                if action(ui, "Add Shot", &format!("Add Shot to Scene {title}")).clicked() {
                    out.edits.push(Edit::CreateShot {
                        name: format!("Shot {}", scene.shots.len() + 1),
                        scene: Some(scene.id),
                    });
                }
                // The buttons take their room first, and the name the rest.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if !renaming {
                        ui.add(Label::new(RichText::new(&scene.name).strong()).truncate());
                    } else if let Some(name) =
                        self.name_box(ui, Named::Scene(scene.id), &scene.name)
                    {
                        out.edits.push(Edit::RenameScene {
                            scene: scene.id,
                            name,
                        });
                    }
                });
            });
        })
        .select_on_click(Selection::Scene(scene.id), out);
    }

    fn unplaced(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selection: Selection,
        out: &mut Outcome,
        layout: &mut Geometry,
    ) {
        let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.heading("Unplaced");
                if action(ui, "Add Shot", "Add unplaced Shot").clicked() {
                    out.edits.push(Edit::CreateShot {
                        name: format!("Shot {}", project.storyboard.unplaced.len() + 1),
                        scene: None,
                    });
                }
            });
            let rows = self.shots(ui, &project.storyboard.unplaced, selection, out);
            if project.storyboard.unplaced.is_empty() {
                ui.weak("Shots that belong to no Scene yet wait here");
            }
            rows
        });
        layout.lists.push(ShotList {
            scene: None,
            area: frame.response.rect,
            rows: frame.inner,
        });
    }

    /// Draws a list of Shots and says where each row is.
    fn shots(
        &mut self,
        ui: &mut Ui,
        shots: &[Shot],
        selection: Selection,
        out: &mut Outcome,
    ) -> Vec<(ShotId, Rect)> {
        let mut rows = Vec::new();
        for shot in shots {
            let selected = selection.shot() == Some(shot.id);
            let id = ui.scope_id().with(("shot", shot.id));
            let drawn = row(ui, id, 2, selected, Some(Dragged::Shot(shot.id)), |ui| {
                let renaming = self.is_renaming(Named::Shot(shot.id));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let title = format!("“{}”", shot.name);
                    if action(ui, "Delete", &format!("Delete Shot {title}")).clicked() {
                        out.edits.push(Edit::DeleteShot(shot.id));
                    }
                    if action(ui, "Rename", &format!("Rename Shot {title}")).clicked() {
                        self.start_renaming(Named::Shot(shot.id), &shot.name);
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if !renaming {
                            ui.add(Label::new(&shot.name).truncate());
                            let takes = RichText::new(takes(shot)).small().weak();
                            ui.add(Label::new(takes).truncate());
                        } else if let Some(name) =
                            self.name_box(ui, Named::Shot(shot.id), &shot.name)
                        {
                            out.edits.push(Edit::RenameShot {
                                shot: shot.id,
                                name,
                            });
                        }
                    });
                });
            });
            rows.push((shot.id, drawn.rect));
            drawn.select_on_click(Selection::Shot(shot.id), out);
        }
        rows
    }

    fn start_renaming(&mut self, of: Named, name: &str) {
        self.renaming = Some(Renaming {
            of,
            text: name.to_owned(),
            fresh: true,
        });
    }

    fn is_renaming(&self, of: Named) -> bool {
        self.renaming.as_ref().is_some_and(|r| r.of == of)
    }

    /// While `of` is being renamed, its text box in place of its name.
    /// Returns the new name once the user commits one; Escape or an
    /// unchanged name ends it without.
    fn name_box(&mut self, ui: &mut Ui, of: Named, current: &str) -> Option<String> {
        let renaming = self
            .renaming
            .as_mut()
            .filter(|renaming| renaming.of == of)?;
        let response = ui.add(
            TextEdit::singleline(&mut renaming.text)
                .id_salt(("rename", format!("{of:?}")))
                .hint_text("New name")
                .desired_width(ui.available_width().min(160.0)),
        );
        if renaming.fresh {
            response.request_focus();
            // So that typing replaces the old name.
            let mut state = TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(renaming.text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), response.id);
            renaming.fresh = false;
        }
        let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let committed = response.lost_focus() && !cancelled;
        if !(committed || cancelled) {
            return None;
        }
        let finished = self.renaming.take()?;
        (committed && finished.text != current).then_some(finished.text)
    }

    /// Follows a drag over the panel, shows where it would land, and turns
    /// its release into an edit.
    fn drag_and_drop(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        layout: &Geometry,
        out: &mut Outcome,
    ) {
        let ctx = ui.ctx().clone();
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(&ctx) else {
            self.pointer = None;
            return;
        };
        let at = ctx.input(|input| input.pointer.latest_pos());
        self.pointer = at.or(self.pointer);
        let released = ctx.input(|input| input.pointer.any_released());
        let Some(at) = self.pointer else { return };
        let drop = aim(*dragged, at, layout);
        if released {
            self.pointer = None;
            // Let go anywhere else, it is another panel's to take; egui
            // clears what nobody took.
            if let Some(drop) = drop {
                egui::DragAndDrop::clear_payload(&ctx);
                out.edits.extend(drop.edit(project));
            }
        } else if let Some(drop) = drop {
            ui.painter()
                .rect_filled(drop.line(), 1.0, ui.visuals().selection.stroke.color);
        }
    }
}

/// The Shot let go over `area` this frame, if one was, for another panel to
/// take. While one is being dragged over it, `area` is outlined.
pub(crate) fn drop_target(ui: &Ui, area: Rect) -> Option<ShotId> {
    let ctx = ui.ctx();
    let Dragged::Shot(shot) = *egui::DragAndDrop::payload::<Dragged>(ctx)? else {
        return None;
    };
    let (released, at) = ctx.input(|i| (i.pointer.any_released(), i.pointer.latest_pos()));
    if !at.is_some_and(|at| area.contains(at)) {
        return None;
    }
    if released {
        egui::DragAndDrop::clear_payload(ctx);
        return Some(shot);
    }
    ui.painter().rect_stroke(
        area,
        2.0,
        ui.visuals().selection.stroke,
        egui::StrokeKind::Inside,
    );
    None
}

/// Where dropping `dragged` at `at` would put it.
fn aim(dragged: Dragged, at: Pos2, layout: &Geometry) -> Option<Landing> {
    match dragged {
        Dragged::Scene(scene) => {
            let others: Vec<&Rect> = layout
                .scenes
                .iter()
                .filter(|(id, _)| *id != scene)
                .map(|(_, rect)| rect)
                .collect();
            let (index, line) = slot(&others, at.y, layout_span(layout)?);
            Some(Landing::Scene { scene, index, line })
        }
        Dragged::Shot(shot) => {
            let list = layout.lists.iter().find(|list| list.area.contains(at))?;
            let others: Vec<&Rect> = list
                .rows
                .iter()
                .filter(|(id, _)| *id != shot)
                .map(|(_, rect)| rect)
                .collect();
            let (index, line) = slot(&others, at.y, list.area);
            Some(Landing::Shot {
                shot,
                scene: list.scene,
                index,
                line,
            })
        }
    }
}

/// The position among `others`, which are stacked top to bottom, whose
/// centres `y` is below, and a line to draw there inside `area`.
fn slot(others: &[&Rect], y: f32, area: Rect) -> (usize, Rect) {
    let index = others.iter().filter(|rect| rect.center().y < y).count();
    let line_y = match (index.checked_sub(1).map(|i| others[i]), others.get(index)) {
        (Some(before), Some(after)) => (before.bottom() + after.top()) / 2.0,
        (Some(before), None) => before.bottom() + 1.0,
        (None, Some(after)) => after.top() - 1.0,
        (None, None) => area.center().y,
    };
    let line = Rect::from_min_size(
        Pos2::new(area.left(), line_y - 1.0),
        vec2(area.width(), 2.0),
    );
    (index, line)
}

/// The room all Scenes take, for a line to span.
fn layout_span(layout: &Geometry) -> Option<Rect> {
    layout
        .scenes
        .iter()
        .map(|(_, rect)| *rect)
        .reduce(|a, b| a.union(b))
}

impl Landing {
    /// The edit this drop is, unless it would change nothing.
    fn edit(&self, project: &Project) -> Option<Edit> {
        let storyboard = &project.storyboard;
        match *self {
            Landing::Scene { scene, index, .. } => {
                let now = storyboard.scenes.iter().position(|s| s.id == scene)?;
                (now != index).then_some(Edit::ReorderScene {
                    scene,
                    index: u32::try_from(index).ok()?,
                })
            }
            Landing::Shot {
                shot, scene, index, ..
            } => {
                let list = match scene {
                    Some(scene) => &storyboard.scenes.iter().find(|s| s.id == scene)?.shots,
                    None => &storyboard.unplaced,
                };
                let same = list.iter().position(|s| s.id == shot) == Some(index);
                (!same).then_some(Edit::MoveShot {
                    shot,
                    scene,
                    index: u32::try_from(index).ok()?,
                })
            }
        }
    }
}

/// How many Takes a Shot has and whether one is selected.
fn takes(shot: &Shot) -> String {
    match (shot.takes.len(), shot.selected_take) {
        (0, _) => "No Takes".to_owned(),
        (n, selected) => {
            let noun = if n == 1 { "Take" } else { "Takes" };
            let state = if selected.is_some() {
                "one selected"
            } else {
                "none selected"
            };
            format!("{n} {noun}, {state}")
        }
    }
}

/// A small button that a screen reader, and a test, can tell from the same
/// button on another row by `label`.
fn action(ui: &mut Ui, text: &str, label: &str) -> Response {
    let response = ui.small_button(text);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    response
}

/// How much higher a row is for each small line of text after its first.
const SECOND_LINE: f32 = 14.0;

/// What one drawn row gives back.
struct Row {
    response: Response,
    rect: Rect,
}

impl Row {
    /// A plain click on the row selects `what`.
    fn select_on_click(self, what: Selection, out: &mut Outcome) -> Row {
        if self.response.clicked() {
            out.select = Some(what);
        }
        self
    }
}

/// A row of `lines` lines of text across the list: highlighted when selected, and
/// draggable when it carries a payload. What it holds is drawn over it, so
/// its own buttons take their clicks first.
fn row(
    ui: &mut Ui,
    id: Id,
    lines: u8,
    selected: bool,
    payload: Option<Dragged>,
    contents: impl FnOnce(&mut Ui),
) -> Row {
    let height = ui.spacing().interact_size.y + 6.0 + f32::from(lines - 1) * SECOND_LINE;
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    if let Some(payload) = payload {
        response.dnd_set_drag_payload(payload);
    }
    let visuals = ui.visuals();
    let fill = if selected {
        visuals.selection.bg_fill
    } else if response.hovered() {
        // Any stronger, and grey text on it is hard to read.
        visuals.faint_bg_color
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 2.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    if selected {
        legible::on_selection(&mut inner);
    }
    contents(&mut inner);
    Row { response, rect }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;
    use studio_core::{NodeGraph, Set};

    #[test]
    fn every_text_is_legible() {
        let shot = |id| Shot {
            id: ShotId(id),
            name: format!("Shot {id}"),
            graph: NodeGraph::default(),
            set: Set::default(),
            takes: Vec::new(),
            selected_take: None,
        };
        let empty = project();
        let mut full = project();
        full.storyboard.unplaced = vec![shot(1), shot(2)];
        full.storyboard.scenes = [Vec::new(), vec![shot(3)]]
            .into_iter()
            .zip(1..)
            .map(|(shots, id)| Scene {
                id: SceneId(id),
                name: format!("Scene {id}"),
                shots,
            })
            .collect();

        for (project, selection) in [
            (&empty, Selection::Nothing),
            (&full, Selection::Nothing),
            (&full, Selection::Shot(ShotId(1))),
            (&full, Selection::Scene(SceneId(1))),
        ] {
            assert_legible_everywhere(|ui| {
                StoryboardPanel::default().show(ui, project, selection);
            });
        }
    }

    fn rect(top: f32, bottom: f32) -> Rect {
        Rect::from_min_max(Pos2::new(0.0, top), Pos2::new(100.0, bottom))
    }

    #[test]
    fn a_drop_lands_among_the_others_by_where_the_pointer_is_below_their_centres() {
        let (a, b, c) = (rect(0.0, 10.0), rect(12.0, 22.0), rect(24.0, 34.0));
        let others = [&a, &b, &c];
        let area = rect(0.0, 40.0);

        assert_eq!(slot(&others, 2.0, area).0, 0);
        assert_eq!(slot(&others, 15.0, area).0, 1);
        assert_eq!(slot(&others, 25.0, area).0, 2);
        assert_eq!(slot(&others, 39.0, area).0, 3);
        assert_eq!(slot(&[], 5.0, area).0, 0);
    }

    #[test]
    fn a_line_is_drawn_between_the_rows_it_lands_between() {
        let (a, b) = (rect(0.0, 10.0), rect(12.0, 22.0));

        let (index, line) = slot(&[&a, &b], 16.0, rect(0.0, 30.0));

        assert_eq!(index, 1);
        assert_eq!(line.center().y, 11.0);
    }
}
