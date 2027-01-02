//! The Inspector's account of what is selected in the Set of a Shot: the numbers of
//! a Set Piece, a light or the environment.

use egui::{Id, RichText, Role, Ui, WidgetInfo, ecolor};
use studio_core::api::Command;
use studio_core::{
    CameraAngles, Color, Environment, EnvironmentKind, Light, LightChange, LightKind, Millionths,
    Project, SceneId, SetHolder, SetPiece, SetPieceChange, ShotId,
};

use super::{InspectorPanel, Outcome, Shown};
use crate::legible::aside;
use crate::selection::SetPart;
use crate::set_parts::{self, Held, Thing, aim, direction, rounded};
use crate::words::{exactly, read_number, with_unit};

const SIDES: [&str; 3] = ["X", "Y", "Z"];

/// The boxes of one thing: what it is called in their names for a screen reader,
/// and what tells them from those of another.
#[derive(Clone, Copy)]
pub(super) struct Boxes {
    pub(super) of: &'static str,
    pub(super) id: Id,
}

/// Angles that were typed. Others may say the same, as 270° and −90° do, and the
/// user goes on with theirs for as long as they are true.
#[derive(Debug)]
pub(super) struct Angles {
    of: Id,
    /// Turn, tilt and roll. What doesn't roll has none.
    degrees: [f64; 3],
}

/// Whether numbers that were worked out are those that are kept.
fn are_same<const N: usize>(now: [f64; N], found: [Millionths; N]) -> bool {
    let mut pairs = now.iter().zip(&found);
    pairs.all(|(now, found)| (now - found.value()).abs() < 3e-6)
}

fn rotation([turn, tilt, roll]: [f64; 3]) -> [Millionths; 4] {
    let pan = -turn;
    CameraAngles { pan, tilt, roll }.rotation()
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
        let is_open = shown.scope.is_some_and(|scope| held.is_open(scope));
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
        if !is_open {
            // A box lets go of what was typed when it is shut.
            out.arrange = None;
            out.refused = None;
        }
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
    pub(super) fn number(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        (name, unit): (&str, &str),
        now: Millionths,
        out: &mut Outcome,
    ) -> Option<Millionths> {
        let typed = self.value_box(ui, boxes, (name, unit), now.value(), out)?;
        let number = Millionths::new(typed);
        if number.is_none() {
            out.refused = Some(format!("{name}: {typed} is too large."));
        }
        number.filter(|number| *number != now)
    }

    /// The same for one that isn't kept as it is shown.
    fn value_box(
        &mut self,
        ui: &mut Ui,
        Boxes { of, id }: Boxes,
        (name, unit): (&str, &str),
        now: f64,
        out: &mut Outcome,
    ) -> Option<f64> {
        let label = format!("{of} {}", name.to_lowercase());
        let text = with_unit(name, unit);
        let shown = exactly(now);
        ui.horizontal(|ui| self.typed(ui, id, (&text, &label), &shown, out, read_number))
            .inner
    }

    /// Boxes with these `angles`. Returns them with what was typed.
    fn angles(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        names: &[&str],
        angles: [f64; 3],
        out: &mut Outcome,
    ) -> Option<[f64; 3]> {
        let mut to = angles;
        for (angle, name) in to.iter_mut().zip(names) {
            if let Some(typed) = self.value_box(ui, boxes, (name, "°"), *angle, out) {
                *angle = typed;
            }
        }
        if to == angles {
            return None;
        }
        self.angles = Some(Angles {
            of: boxes.id,
            degrees: to,
        });
        Some(to)
    }

    /// The angles that were typed for `of`, if they are still true.
    fn typed_angles(&self, of: Id, are_true: impl Fn([f64; 3]) -> bool) -> Option<[f64; 3]> {
        let typed = self.angles.as_ref().filter(|typed| typed.of == of)?;
        Some(typed.degrees).filter(|degrees| are_true(*degrees))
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

    pub(super) fn turned(
        &mut self,
        ui: &mut Ui,
        boxes: Boxes,
        now: [Millionths; 4],
        out: &mut Outcome,
    ) -> Option<[Millionths; 4]> {
        let parts = now.map(Millionths::value);
        let is_now = |angles| {
            let found = rotation(angles);
            // The opposite of a rotation is the same one.
            are_same(parts, found) || are_same(parts.map(|part| -part), found)
        };
        let angles = self.typed_angles(boxes.id, is_now).unwrap_or_else(|| {
            let angles = CameraAngles::of(now);
            [-angles.pan, angles.tilt, angles.roll].map(rounded)
        });
        let to = self.angles(ui, boxes, &["Turn", "Tilt", "Roll"], angles, out);
        aside(
            ui,
            "Turned to its left, tilted to its front and rolled to its left side.",
        );
        to.map(rotation)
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
        let towards = |[turn, tilt, _]: [f64; 3]| direction([turn, tilt]);
        let parts = now.map(Millionths::value);
        let is_now = |angles| towards(angles).is_some_and(|found| are_same(parts, found));
        let angles = self.typed_angles(boxes.id, is_now).unwrap_or_else(|| {
            let [turn, tilt] = aim(now);
            [turn, tilt, 0.0]
        });
        let to = self.angles(ui, boxes, &["Turn", "Tilt"], angles, out);
        aside(
            ui,
            "Positive to the left and up. −90° of tilt is straight down.",
        );
        towards(to?)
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
    let about = held.thing.about(project);
    let storyboard = &project.storyboard;
    let of = match (held.holder, storyboard.scene_of(shot)) {
        (SetHolder::Scene(_), Some(scene)) => {
            let shots = set_parts::shared_by(scene);
            format!("in the Location of “{}”, which {shots} share", scene.name)
        }
        _ => "in this Shot alone".to_owned(),
    };
    let found = storyboard.shot(shot);
    let hidden = match found.is_some_and(|shot| set_parts::is_hidden(shot, held.thing.part())) {
        true => ", and hidden here",
        false => "",
    };
    format!("{about}, {of}{hidden}")
}

/// What surrounds a Location: one colour, or one of the pictures that can. Returns
/// another that was picked.
fn look_menu(ui: &mut Ui, project: &Project, now: EnvironmentKind) -> Option<EnvironmentKind> {
    let pictures = project.assets.iter();
    let pictures: Vec<_> = pictures
        .filter(|asset| asset.shows_all_directions())
        .collect();
    let shown = set_parts::look(project, &now);
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label("Picture");
        let menu = egui::ComboBox::from_id_salt("environment picture")
            .selected_text(shown)
            .truncate()
            .show_ui(ui, |ui| {
                let is_colour = matches!(now, EnvironmentKind::Color(_));
                if ui.selectable_label(is_colour, set_parts::ONE_COLOUR).clicked() && !is_colour {
                    picked = Some(set_parts::first_colour());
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
