//! The Inspector's account of what is selected in the Set of a Shot: the numbers of
//! a Set Piece, a light or the environment.

use egui::{Id, RichText, Role, Ui, WidgetInfo, ecolor};
use studio_core::api::Command;
use studio_core::{
    CameraAngles, Color, Environment, EnvironmentKind, Light, LightChange, LightKind, Millionths,
    Project, Scene, SceneId, SetHolder, SetPiece, SetPieceChange, ShotId,
};

use super::{InspectorPanel, Outcome, Shown};
use crate::legible::aside;
use crate::selection::SetPart;
use crate::set_parts::{self, Held, Thing, aim, direction};
use crate::set_viewport::is_open;
use crate::words::thousandths;

const SIDES: [&str; 3] = ["X", "Y", "Z"];

/// The boxes of one thing: what it is called in their names for a screen reader,
/// and what tells them from those of another.
#[derive(Clone, Copy)]
struct Boxes {
    of: &'static str,
    id: Id,
}

impl InspectorPanel {
    /// `part` of the Set of `shot`, if it is still there.
    pub(super) fn in_set(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        (shot, part): (ShotId, SetPart),
        shown: Shown<'_>,
        out: &mut Outcome,
    ) {
        let Some(held) = set_parts::find(project, shot, part) else {
            return;
        };
        let Held { holder, thing } = held;
        ui.label(RichText::new(thing.name()).strong());
        aside(ui, whose(project, shot, held));
        let is_open = is_open(holder, shown.scope);
        if !is_open {
            aside(
                ui,
                "The list beside the Set Viewport has what can be done about it in this Shot, \
                 and changes it for all of them.",
            );
        }
        let id = ui.make_persistent_id(("in the Set", part));
        ui.add_enabled_ui(is_open, |ui| match (thing, holder) {
            (Thing::SetPiece(piece), _) => self.set_piece(ui, project, id, piece, shown, out),
            (Thing::Light(light), _) => self.light(ui, id, light, shown, out),
            (Thing::Environment(environment), SetHolder::Scene(scene)) => {
                self.environment(ui, project, (id, scene), *environment, shown, out);
            }
            (Thing::Environment(_), SetHolder::Shot(_)) => {}
        });
    }

    fn set_piece(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        id: Id,
        piece: &SetPiece,
        shown: Shown<'_>,
        out: &mut Outcome,
    ) {
        if let Ok(asset) = project.asset(piece.asset) {
            ui.label(format!("Asset: {}", asset.name));
        }
        let boxes = Boxes {
            of: "Set Piece",
            id,
        };
        let now = piece.transform;
        let change = SetPieceChange {
            position: self.standing(ui, boxes, now.position, out),
            rotation: self.turned(ui, boxes, now.rotation, out),
            scale: self.along_sides(ui, boxes, ("Scale", ""), now.scale, out),
            ..SetPieceChange::default()
        };
        aside(ui, "Below 0 it is mirrored.");
        if change != SetPieceChange::default() {
            out.arrange = Some(Command::UpdateSetPiece {
                project: shown.project,
                item: piece.id,
                change,
            });
        }
    }

    fn light(&mut self, ui: &mut Ui, id: Id, light: &Light, shown: Shown<'_>, out: &mut Outcome) {
        let boxes = Boxes { of: "Light", id };
        let now = light.settings;
        let (unit, about) = match now.kind {
            LightKind::Directional { .. } => ("lx", "2 to 3 lux make white look white."),
            _ => (
                "cd",
                "In candela. What is twice as far away has a quarter of it.",
            ),
        };
        let brightness = self.number(ui, boxes, ("Brightness", unit), now.brightness, out);
        aside(ui, about);
        let color = self.color(ui, boxes, now.color, out);
        let kind = self.light_kind(ui, boxes, now.kind, out);
        let change = LightChange {
            name: None,
            kind,
            color,
            brightness,
        };
        if change != LightChange::default() {
            out.arrange = Some(Command::UpdateLight {
                project: shown.project,
                item: light.id,
                change,
            });
        }
    }

    /// Where a light is and where it shines. Returns all of it if any is changed.
    fn light_kind(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        kind: LightKind,
        out: &mut Outcome,
    ) -> Option<LightKind> {
        match kind {
            LightKind::Point { position } => {
                let position = self.standing(ui, boxes, position, out)?;
                Some(LightKind::Point { position })
            }
            LightKind::Directional { direction } => {
                let direction = self.aimed(ui, boxes, direction, out)?;
                Some(LightKind::Directional { direction })
            }
            LightKind::Spot {
                position,
                direction,
                inner,
                outer,
            } => {
                let moved = self.standing(ui, boxes, position, out);
                let aimed = self.aimed(ui, boxes, direction, out);
                let narrowed = self.number(ui, boxes, ("Inner cone", "°"), inner, out);
                let widened = self.number(ui, boxes, ("Outer cone", "°"), outer, out);
                aside(
                    ui,
                    "Away from its direction: it is at its full brightness within the inner \
                     cone, and there is nothing of it outside the outer one.",
                );
                let to = LightKind::Spot {
                    position: moved.unwrap_or(position),
                    direction: aimed.unwrap_or(direction),
                    inner: narrowed.unwrap_or(inner),
                    outer: widened.unwrap_or(outer),
                };
                (to != kind).then_some(to)
            }
        }
    }

    fn environment(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        (id, scene): (Id, SceneId),
        now: Environment,
        shown: Shown<'_>,
        out: &mut Outcome,
    ) {
        let boxes = Boxes {
            of: "Environment",
            id,
        };
        let look = look_menu(ui, project, now.kind);
        let brightness = self.number(ui, boxes, ("Brightness", "×"), now.brightness, out);
        let kind = match now.kind {
            EnvironmentKind::Color(color) => {
                (self.color(ui, boxes, color, out)).map(EnvironmentKind::Color)
            }
            EnvironmentKind::Picture { asset, turn } => {
                let turn = self.number(ui, boxes, ("Turn", "°"), turn, out);
                aside(ui, "To the left, as seen from inside.");
                turn.map(|turn| EnvironmentKind::Picture { asset, turn })
            }
        };
        let to = Environment {
            kind: look.or(kind).unwrap_or(now.kind),
            brightness: brightness.unwrap_or(now.brightness),
        };
        if to != now {
            out.arrange = Some(Command::SetEnvironment {
                project: shown.project,
                scene,
                environment: Some(to),
            });
        }
    }

    /// A box with the number `now`. Returns another that was typed.
    fn number(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        (name, unit): (&str, &str),
        now: Millionths,
        out: &mut Outcome,
    ) -> Option<Millionths> {
        let typed = self.degrees(ui, boxes, (name, unit), now.value(), out)?;
        let number = Millionths::new(typed);
        if number.is_none() {
            out.refused = Some(format!("{name}: {typed} is too large."));
        }
        number.filter(|number| *number != now)
    }

    /// The same for one that is worked out from what is kept.
    fn degrees(
        &mut self,
        ui: &mut Ui,
        Boxes { of, id }: Boxes,
        (name, unit): (&str, &str),
        now: f64,
        out: &mut Outcome,
    ) -> Option<f64> {
        let label = format!("{of} {}", name.to_lowercase());
        let text = match unit {
            "" => name.to_owned(),
            unit => format!("{name} ({unit})"),
        };
        let shown = thousandths(now);
        ui.horizontal(|ui| self.typed(ui, id, (&text, &label), &shown, out, read))
            .inner
    }

    fn along_sides(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        (name, unit): (&str, &str),
        now: [Millionths; 3],
        out: &mut Outcome,
    ) -> Option<[Millionths; 3]> {
        let mut to = now;
        for (number, side) in to.iter_mut().zip(SIDES) {
            let name = format!("{name} {side}");
            if let Some(typed) = self.number(ui, boxes, (&name, unit), *number, out) {
                *number = typed;
            }
        }
        (to != now).then_some(to)
    }

    fn standing(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        now: [Millionths; 3],
        out: &mut Outcome,
    ) -> Option<[Millionths; 3]> {
        let to = self.along_sides(ui, boxes, ("Position", "m"), now, out);
        aside(ui, "Y is how high it is.");
        to
    }

    fn turned(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        now: [Millionths; 4],
        out: &mut Outcome,
    ) -> Option<[Millionths; 4]> {
        let angles = CameraAngles::of(now);
        let turn = self.degrees(ui, boxes, ("Turn", "°"), -angles.pan, out);
        let tilt = self.degrees(ui, boxes, ("Tilt", "°"), angles.tilt, out);
        let roll = self.degrees(ui, boxes, ("Roll", "°"), angles.roll, out);
        aside(
            ui,
            "Turned to its left, tilted to its front and rolled to its left side.",
        );
        let to = CameraAngles {
            pan: turn.map_or(angles.pan, |turn| -turn),
            tilt: tilt.unwrap_or(angles.tilt),
            roll: roll.unwrap_or(angles.roll),
        };
        (to != angles).then(|| to.rotation())
    }

    /// Where a light shines, as two angles from ahead of a camera that isn't
    /// turned.
    fn aimed(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        now: [Millionths; 3],
        out: &mut Outcome,
    ) -> Option<[Millionths; 3]> {
        let angles = aim(now);
        let turn = self.degrees(ui, boxes, ("Turn", "°"), angles[0], out);
        let tilt = self.degrees(ui, boxes, ("Tilt", "°"), angles[1], out);
        aside(
            ui,
            "Positive to the left and up. −90° of tilt is straight down.",
        );
        if turn.is_none() && tilt.is_none() {
            return None;
        }
        direction([turn.unwrap_or(angles[0]), tilt.unwrap_or(angles[1])])
    }

    /// A colour as most programs write one.
    fn color(
        &mut self,
        ui: &mut Ui,
        Boxes { of, id }: Boxes,
        now: Color,
        out: &mut Outcome,
    ) -> Option<Color> {
        let encoded = encoded(now);
        let text = format!("#{:02X}{:02X}{:02X}", encoded[0], encoded[1], encoded[2]);
        let label = format!("{of} colour");
        let typed = ui.horizontal(|ui| {
            let side = ui.spacing().interact_size.y;
            let (at, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
            let [r, g, b] = encoded;
            let fill = ecolor::Color32::from_rgb(r, g, b);
            ui.painter().rect_filled(at.shrink(2.0), 2.0, fill);
            self.typed(ui, id, ("Colour", &label), &text, out, read_color)
        });
        typed.inner
    }
}

/// Who `held` is for.
fn whose(project: &Project, shot: ShotId, held: Held<'_>) -> String {
    let kind = held.thing.kind(project);
    let storyboard = &project.storyboard;
    let scene = |id| {
        storyboard
            .scenes
            .iter()
            .find(|scene: &&Scene| scene.id == id)
    };
    let of = match held.holder {
        SetHolder::Shot(_) => "in this Shot alone".to_owned(),
        SetHolder::Scene(id) => scene(id).map_or_else(String::new, |scene| {
            let shots = set_parts::shared_by(scene);
            format!("in the Location of “{}”, which {shots} share", scene.name)
        }),
    };
    let found = storyboard.shot(shot);
    let hidden = match found.is_some_and(|shot| set_parts::is_hidden(shot, held.thing.part())) {
        true => ", and hidden here",
        false => "",
    };
    format!("{kind}, {of}{hidden}")
}

/// What surrounds a Location: one colour, or one of the pictures that can. Returns
/// another that was picked.
fn look_menu(ui: &mut Ui, project: &Project, now: EnvironmentKind) -> Option<EnvironmentKind> {
    const ONE_COLOUR: &str = "One colour";
    let pictures = project.assets.iter();
    let pictures: Vec<_> = pictures
        .filter(|asset| asset.shows_all_directions())
        .collect();
    let shown = match now {
        EnvironmentKind::Color(_) => ONE_COLOUR,
        EnvironmentKind::Picture { asset, .. } => {
            (project.asset(asset)).map_or("A picture", |asset| &asset.name)
        }
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label("Picture");
        let menu = egui::ComboBox::from_id_salt("environment picture")
            .selected_text(shown)
            .truncate()
            .show_ui(ui, |ui| {
                let is_colour = matches!(now, EnvironmentKind::Color(_));
                if ui.selectable_label(is_colour, ONE_COLOUR).clicked() && !is_colour {
                    let grey = [Millionths::new(0.3).unwrap_or(Millionths::ONE); 3];
                    picked = Some(EnvironmentKind::Color(Color(grey)));
                }
                for asset in &pictures {
                    let is_it =
                        matches!(now, EnvironmentKind::Picture { asset: now, .. } if now == asset.id);
                    if ui.selectable_label(is_it, &asset.name).clicked() && !is_it {
                        let turn = match now {
                            EnvironmentKind::Picture { turn, .. } => turn,
                            EnvironmentKind::Color(_) => Millionths::ZERO,
                        };
                        let asset = asset.id;
                        picked = Some(EnvironmentKind::Picture { asset, turn });
                    }
                }
            });
        menu.response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Environment picture"));
    });
    if pictures.is_empty() {
        aside(
            ui,
            "An imported picture of all directions, twice as wide as high, can be used here.",
        );
    }
    picked
}

/// The number written in `text`.
fn read(text: &str) -> Result<f64, String> {
    let text = text.trim();
    let number = text.parse().ok().filter(|number: &f64| number.is_finite());
    number.ok_or_else(|| format!("“{text}” is not a number: write it like 2.8."))
}

/// `color` as a display is sent it.
fn encoded(color: Color) -> [u8; 3] {
    (color.0).map(|part| ecolor::gamma_u8_from_linear_f32(part.value() as f32))
}

/// A colour that is written like `#FFD9A0`.
fn read_color(text: &str) -> Result<Color, String> {
    let digits = text.trim().trim_start_matches('#');
    let part = |at: usize| {
        let part = u8::from_str_radix(digits.get(at..at + 2)?, 16).ok()?;
        Millionths::new(f64::from(ecolor::linear_f32_from_gamma_u8(part)))
    };
    let color = match digits.len() {
        6 => (0..3).map(|n| part(2 * n)).collect::<Option<Vec<_>>>(),
        _ => None,
    };
    let color = color.and_then(|parts| <[Millionths; 3]>::try_from(parts).ok());
    color.map(Color).ok_or_else(|| {
        let text = text.trim();
        format!("“{text}” is not a colour: write it like #FFD9A0.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_is_written_as_it_is_read() {
        for text in ["#000000", "#FFD9A0", "#01FE80", "#FFFFFF"] {
            let [r, g, b] = encoded(read_color(text).unwrap());
            assert_eq!(format!("#{r:02X}{g:02X}{b:02X}"), text);
        }
        assert_eq!(read_color(" ffffff ").unwrap(), Color::WHITE);
        for text in ["", "#FFF", "#GG0000", "red", "#FFFFFFFF", "ééé"] {
            assert!(read_color(text).is_err(), "{text}");
        }
    }
}
