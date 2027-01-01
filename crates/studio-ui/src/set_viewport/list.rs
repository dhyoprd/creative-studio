//! The list of what is in a Shot's Set, beside its picture: what the Shot inherits
//! of its Location and what is its own, by name. It says who a change is for, and
//! is where things are added, hidden and removed.

use egui::{
    Align, Key, Label, Layout, Modifiers, Rect, Response, RichText, Role, Ui, WidgetInfo,
    WidgetText,
};
use studio_core::api::Command;
use studio_core::{
    AssetId, Color, Environment, LightChange, LightKind, LightSettings, MediaSpec, Millionths,
    Project, ProjectId, Scene, SetHolder, SetItemId, SetPieceChange, Shot, ShotId, SimpleShape,
    Transform,
};

use crate::legible::aside;
use crate::naming::Renaming;
use crate::reach;
use crate::rows::row;
use crate::selection::SetPart;
use crate::set_parts::{self, Held, Thing};

/// What the user wants of the list.
#[derive(Debug, Default)]
pub(super) struct Asked {
    pub(super) command: Option<Command>,
    pub(super) select: Option<SetPart>,
    /// Who changes are for from now on.
    pub(super) scope: Option<SetHolder>,
}

/// What the list is in the middle of.
#[derive(Debug, Default)]
pub(super) struct ItemList {
    renaming: Renaming<SetItemId>,
    /// Whose row the keyboard goes to once it is there.
    focus: Option<SetPart>,
}

/// What a row and the buttons under it are drawn from.
#[derive(Clone, Copy)]
struct Shown<'a> {
    id: ProjectId,
    project: &'a Project,
    shot: &'a Shot,
    /// Who changes are for.
    scope: SetHolder,
    selected: Option<SetPart>,
}

/// How much of `area` the list takes of the picture's width.
pub(super) fn width(area: Rect) -> f32 {
    (area.width() * 0.4).min(210.0)
}

/// Places `asset` where the world begins, so that it stands on the ground.
pub(super) fn on_the_ground(
    id: ProjectId,
    project: &Project,
    holder: SetHolder,
    asset: AssetId,
) -> Option<Command> {
    let found = project.asset(asset).ok()?;
    let bounds = match &found.spec {
        MediaSpec::Mesh(mesh) => mesh.bounds,
        MediaSpec::Splat(splat) => splat.bounds,
        _ => return None,
    };
    let lowest = bounds.corrected(&found.correction).from[1];
    let mut transform = Transform::default();
    transform.position[1] = Millionths::new(-lowest.value()).unwrap_or(Millionths::ZERO);
    Some(Command::PlaceSetPiece {
        project: id,
        holder,
        asset,
        name: None,
        transform,
    })
}

impl ItemList {
    /// Gives the keyboard to the row of `part`, or to none that isn't there yet.
    pub(super) fn focus_on(&mut self, part: Option<SetPart>) {
        self.focus = part;
    }

    /// Draws the list of what is in the Set of `shot`, where changes are for `scope`
    /// and `selected` is selected.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        (id, project, shot): (ProjectId, &Project, &Shot),
        scope: SetHolder,
        selected: Option<SetPart>,
    ) -> Asked {
        let mut out = Asked::default();
        let shown = Shown {
            id,
            project,
            shot,
            scope,
            selected,
        };
        let scene = project.storyboard.scene_of(shot.id);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                switch(ui, scope, scene, shot, &mut out);
                add_menu(ui, shown, scene, &mut out);
                if let Some(scene) = scene {
                    heading(ui, format!("In the Location of “{}”", scene.name));
                    let holder = SetHolder::Scene(scene.id);
                    let things = set_parts::of_location(scene);
                    self.group(ui, shown, holder, things, &mut out);
                }
                heading(ui, "In this Shot alone".to_owned());
                let things = set_parts::of_shot(shot);
                self.group(ui, shown, SetHolder::Shot(shot.id), things, &mut out);
                reach::follow(ui);
            });
        out
    }

    fn group<'a>(
        &mut self,
        ui: &mut Ui,
        shown: Shown<'_>,
        holder: SetHolder,
        things: impl Iterator<Item = Thing<'a>>,
        out: &mut Asked,
    ) {
        let things: Vec<_> = things.collect();
        let mut removed = None;
        for (at, &thing) in things.iter().enumerate() {
            let held = Held { holder, thing };
            let mut removes = self.item(ui, shown, held, out);
            if shown.selected == Some(thing.part()) {
                removes |= self.offers(ui, shown, held, out);
            }
            if removes {
                removed = Some((at, held));
            }
        }
        if things.is_empty() {
            aside(ui, "Nothing yet");
        }
        if let Some((at, held)) = removed {
            out.command = removal(shown.id, held);
            // The keyboard goes on from beside it.
            let beside = things.get(at + 1).or(things[..at].last());
            self.focus = beside.map(|thing| thing.part());
        }
    }

    /// One row: what it is called, what it is and whether it is hidden here. Returns
    /// whether it is to be removed.
    fn item(&mut self, ui: &mut Ui, shown: Shown<'_>, held: Held<'_>, out: &mut Asked) -> bool {
        let Held { holder, thing } = held;
        let part = thing.part();
        let name = thing.name();
        let (is_inherited, of) = match holder {
            SetHolder::Scene(_) => (true, "in the Location"),
            SetHolder::Shot(_) => (false, "in this Shot alone"),
        };
        let is_hidden = is_inherited && set_parts::is_hidden(shown.shot, part);
        let hidden = if is_hidden { ", hidden here" } else { "" };
        let about = thing.about(shown.project);
        let is_selected = shown.selected == Some(part);
        let salt = ui.make_persistent_id(("in the Set", part));
        let mut renamed = None;
        let was_renaming = matches!(part, SetPart::Item(item) if self.renaming.is_of(&item));
        let drawn = row(ui, salt, 2, is_selected, None::<()>, |ui| {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.style_mut().interaction.selectable_labels = false;
                match part {
                    SetPart::Item(item) if was_renaming => {
                        renamed = self.renaming.name_box(ui, &item, name, |_| Ok(()));
                        return;
                    }
                    _ => {}
                }
                let text = match is_hidden {
                    true => RichText::new(name).strikethrough(),
                    false => RichText::new(name).strong(),
                };
                ui.add(Label::new(text).truncate());
                ui.add(Label::new(RichText::new(format!("{about}{hidden}")).small()).truncate());
            });
        });
        let response = drawn.response;
        response.widget_info(|| {
            let label = format!("{name}, {about}, {of}{hidden}");
            WidgetInfo::selected(Role::Button, ui.is_enabled(), is_selected, label)
        });
        let has_renamed =
            was_renaming && !matches!(part, SetPart::Item(item) if self.renaming.is_of(&item));
        if has_renamed || self.focus.take_if(|focus| *focus == part).is_some() {
            // The keyboard goes on from where it was.
            response.request_focus();
        }
        if let Some(name) = renamed {
            out.command = changed_name(shown.id, thing, name);
        }
        if response.clicked() {
            out.select = Some(part);
            if let SetHolder::Shot(_) = holder {
                out.scope = Some(holder);
            }
        }
        response.has_focus()
            && held.is_open(shown.scope)
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Delete))
    }

    /// What can be done with what is selected, under its row. Returns whether it is
    /// to be removed.
    fn offers(&mut self, ui: &mut Ui, shown: Shown<'_>, held: Held<'_>, out: &mut Asked) -> bool {
        let Held { holder, thing } = held;
        let (project, shot, part) = (shown.id, shown.shot.id, thing.part());
        let is_inherited = matches!(holder, SetHolder::Scene(_));
        let is_hidden = is_inherited && set_parts::is_hidden(shown.shot, part);
        let is_open = held.is_open(shown.scope);
        let mut removes = false;
        ui.horizontal_wrapped(|ui| {
            // What is where "Change for all Shots" was harms nothing if that was
            // clicked twice.
            if let SetPart::Item(item) = part
                && is_open
                && ui.small_button("Rename").clicked()
            {
                self.renaming.start(item, thing.name());
            }
            if !is_open {
                let all = ui.small_button("Change for all Shots");
                let about = "From then on, changes of the Location are for every Shot of its Scene";
                if all.on_hover_text(about).clicked() {
                    out.scope = Some(holder);
                    self.focus = Some(part);
                }
                if let Some(copies) = only_here(project, shot, thing) {
                    let only = egui::Button::new("Change only here").small();
                    let only = ui.add_enabled(!is_hidden, only);
                    let about = "Hides it in this Shot, which gets one of its own in its place";
                    if only
                        .on_hover_text(about)
                        .on_disabled_hover_text("It is hidden here")
                        .clicked()
                    {
                        out.command = Some(copies);
                    }
                }
            }
            if is_inherited {
                let text = if is_hidden { "Show here" } else { "Hide here" };
                if ui.small_button(text).clicked() {
                    out.command = Some(hiding(project, shot, part, !is_hidden));
                }
            }
            removes = is_open && ui.small_button("Remove").clicked();
        });
        removes
    }
}

fn heading(ui: &mut Ui, text: String) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).strong().small());
}

/// The switch of who changes are for.
fn switch(ui: &mut Ui, scope: SetHolder, scene: Option<&Scene>, shot: &Shot, out: &mut Asked) {
    aside(ui, "Changes are for");
    let mut side = |ui: &mut Ui, text: String, holder: Option<SetHolder>| -> Response {
        let is_it = holder == Some(scope);
        let text = WidgetText::from(text);
        let button = egui::Button::selectable(is_it, text).wrap();
        let response = ui.add_enabled(holder.is_some(), button);
        if response.clicked() {
            out.scope = holder;
        }
        response
    };
    let own = side(ui, "This Shot".to_owned(), Some(SetHolder::Shot(shot.id)));
    own.on_hover_text("What is in the Location stays as it is for the other Shots");
    match scene {
        Some(scene) => {
            let shots = set_parts::shared_by(scene);
            let text = format!("Location of “{}”, {shots}", scene.name);
            let all = side(ui, text, Some(SetHolder::Scene(scene.id)));
            all.on_hover_text("They share it, and see every change of it");
        }
        None => {
            let none = side(ui, "No Location".to_owned(), None);
            none.on_disabled_hover_text("Only a Shot that is in a Scene has one");
        }
    }
}

/// The menu of what can be added.
fn add_menu(ui: &mut Ui, shown: Shown<'_>, scene: Option<&Scene>, out: &mut Asked) {
    let (project, holder) = (shown.id, shown.scope);
    let text = match holder {
        SetHolder::Scene(_) => "Add to the Location",
        SetHolder::Shot(_) => "Add to this Shot",
    };
    ui.menu_button(text, |ui| {
        ui.menu_button("Simple shape", |ui| {
            for shape in SimpleShape::ALL {
                if ui.button(shape.to_string()).clicked() {
                    // They are made to stand on the ground where the world begins.
                    out.command = Some(Command::PlaceSimpleShape {
                        project,
                        holder,
                        shape,
                        name: None,
                        transform: Transform::default(),
                    });
                }
            }
        });
        let assets = shown.project.assets.iter();
        let mut assets = assets.filter(|asset| asset.kind().is_three_d()).peekable();
        ui.add_enabled_ui(assets.peek().is_some(), |ui| {
            let menu = ui.menu_button("3D Asset", |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for asset in assets {
                        if ui.button(&asset.name).clicked() {
                            out.command = on_the_ground(project, shown.project, holder, asset.id);
                            ui.close();
                        }
                    }
                });
            });
            let none = "Import a mesh or a splat first";
            menu.response.on_disabled_hover_text(none);
        });
        for kind in new_lights() {
            if ui.button(kind.name()).clicked() {
                out.command = Some(Command::PlaceLight {
                    project,
                    holder,
                    name: None,
                    settings: LightSettings {
                        kind,
                        color: Color::WHITE,
                        brightness: brightness(&kind),
                    },
                });
            }
        }
        let free = scene.filter(|scene| {
            holder == SetHolder::Scene(scene.id) && scene.location.environment.is_none()
        });
        let environment = ui.add_enabled(free.is_some(), egui::Button::new("Environment"));
        let why_not = match holder {
            SetHolder::Scene(_) => "The Location has one",
            SetHolder::Shot(_) => "Only a Location has one, for all its Shots",
        };
        if let Some(scene) = free
            && environment.clicked()
        {
            out.command = Some(Command::SetEnvironment {
                project,
                scene: scene.id,
                environment: Some(Environment {
                    kind: set_parts::first_colour(),
                    brightness: Millionths::ONE,
                }),
            });
            out.select = Some(SetPart::Environment);
        }
        environment.on_disabled_hover_text(why_not);
    });
}

fn millionths(numbers: [f64; 3]) -> [Millionths; 3] {
    numbers.map(|number| Millionths::new(number).unwrap_or(Millionths::ZERO))
}

/// Towards where these angles say, or else down.
fn aimed(angles: [f64; 2]) -> [Millionths; 3] {
    set_parts::direction(angles).unwrap_or(millionths([0.0, -1.0, 0.0]))
}

/// Lights as they are at first: before and above who stands where the world begins.
fn new_lights() -> [LightKind; 3] {
    [
        LightKind::Point {
            position: millionths([1.0, 2.2, 1.5]),
        },
        LightKind::Spot {
            position: millionths([1.0, 3.0, 2.0]),
            direction: aimed([25.0, -45.0]),
            inner: Millionths::whole(20),
            outer: Millionths::whole(35),
        },
        LightKind::Directional {
            direction: aimed([30.0, -50.0]),
        },
    ]
}

/// What makes something white about as bright as a picture shows, from where a new
/// light is.
fn brightness(kind: &LightKind) -> Millionths {
    Millionths::whole(match kind {
        LightKind::Point { .. } => 10,
        LightKind::Spot { .. } => 25,
        LightKind::Directional { .. } => 2,
    })
}

/// Gives `shot` a copy of `thing` of its own in its place. An environment is a
/// Location's alone.
fn only_here(project: ProjectId, shot: ShotId, thing: Thing<'_>) -> Option<Command> {
    // It has to say what is different, and the name is what nobody sees.
    let name = Some(thing.name().to_owned());
    match thing {
        Thing::SetPiece(piece) => Some(Command::UpdateSetPieceInShot {
            project,
            shot,
            item: piece.id,
            change: SetPieceChange {
                name,
                ..SetPieceChange::default()
            },
        }),
        Thing::Light(light) => Some(Command::UpdateLightInShot {
            project,
            shot,
            item: light.id,
            change: LightChange {
                name,
                ..LightChange::default()
            },
        }),
        Thing::Environment(_) => None,
    }
}

/// An environment has no name.
fn changed_name(project: ProjectId, thing: Thing<'_>, name: String) -> Option<Command> {
    let name = Some(name);
    match thing {
        Thing::SetPiece(piece) => Some(Command::UpdateSetPiece {
            project,
            item: piece.id,
            change: SetPieceChange {
                name,
                ..SetPieceChange::default()
            },
        }),
        Thing::Light(light) => Some(Command::UpdateLight {
            project,
            item: light.id,
            change: LightChange {
                name,
                ..LightChange::default()
            },
        }),
        Thing::Environment(_) => None,
    }
}

fn hiding(project: ProjectId, shot: ShotId, part: SetPart, hides: bool) -> Command {
    match (part, hides) {
        (SetPart::Item(item), true) => Command::HideSetItem {
            project,
            shot,
            item,
        },
        (SetPart::Item(item), false) => Command::ShowSetItem {
            project,
            shot,
            item,
        },
        (SetPart::Environment, true) => Command::HideEnvironment { project, shot },
        (SetPart::Environment, false) => Command::ShowEnvironment { project, shot },
    }
}

fn removal(project: ProjectId, held: Held<'_>) -> Option<Command> {
    match (held.thing.part(), held.holder) {
        (SetPart::Item(item), _) => Some(Command::RemoveSetItem { project, item }),
        (SetPart::Environment, SetHolder::Scene(scene)) => Some(Command::SetEnvironment {
            project,
            scene,
            environment: None,
        }),
        // Only a Location has one.
        (SetPart::Environment, SetHolder::Shot(_)) => None,
    }
}
