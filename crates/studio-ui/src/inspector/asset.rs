//! The Inspector's account of a 3D Asset: what it is, how large beside a person, and
//! what corrects it in every Set.

use egui::{RichText, Sense, Ui, vec2};
use studio_core::api::Command;
use studio_core::{Asset, Correction, Millionths};
use studio_render::Portrait;

use super::set_item::Boxes;
use super::{InspectorPanel, Outcome, Shown};
use crate::assets;
use crate::legible::aside;
use crate::portraits::Portraits;
use crate::rows::action;
use crate::set_parts::kept;

/// The most that the picture takes, in points.
const PICTURE: egui::Vec2 = vec2(280.0, 190.0);
/// The axes of a 3D Asset, and where each goes.
const AXES: [(&str, &str); 3] = [
    ("X", "From its right to its left"),
    ("Y", "Upright"),
    ("Z", "From its back to its front"),
];

impl InspectorPanel {
    /// `asset`, which is a mesh or a splat.
    pub(super) fn three_d_asset(
        &mut self,
        ui: &mut Ui,
        asset: &Asset,
        shown: Shown<'_>,
        portraits: &mut Portraits<'_>,
        out: &mut Outcome,
    ) {
        ui.label(RichText::new(&asset.name).strong());
        ui.horizontal_wrapped(|ui| assets::what_three_d(ui, asset));
        let width = ui.available_width().min(PICTURE.x);
        let size = vec2(width, width * PICTURE.y / PICTURE.x);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        portraits.show(ui, area, asset, &Portrait::beside_a_person(asset));
        aside(ui, "The person beside it is 1.75 m high.");

        ui.label(RichText::new("Correction").strong());
        aside(ui, "In every Set that has it. Its file stays as it is.");
        let boxes = Boxes {
            of: "Asset",
            id: ui.make_persistent_id(("the correction of", asset.id)),
        };
        let now = asset.correction;
        let scale = self.number(ui, boxes, ("Scale", "×"), now.scale, out);
        let quarter = quarters(ui, now.rotation);
        let typed = self.turned(ui, boxes, now.rotation, out);
        let correction = Correction {
            rotation: quarter.or(typed).unwrap_or(now.rotation),
            scale: scale.unwrap_or(now.scale),
        };
        if correction != now {
            out.arrange = Some(Command::SetCorrection {
                project: shown.project,
                asset: asset.id,
                correction,
            });
        }
    }
}

/// Buttons that turn what is turned by `rotation` a quarter further about each axis.
/// Returns the rotation after the one that was clicked.
fn quarters(ui: &mut Ui, rotation: [Millionths; 4]) -> Option<[Millionths; 4]> {
    let mut to = None;
    for (axis, (name, about)) in AXES.into_iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("About {name}")).on_hover_text(about);
            for (text, is_back) in [("−90°", true), ("+90°", false)] {
                if action(ui, text, &format!("Turn {text} about {name}")).clicked() {
                    to = Some(a_quarter_further(rotation, axis, is_back));
                }
            }
        });
    }
    to
}

/// `rotation`, and then a quarter turn about `axis` of the world, seen from its tip
/// against the clock unless it goes back.
fn a_quarter_further(rotation: [Millionths; 4], axis: usize, is_back: bool) -> [Millionths; 4] {
    use std::f64::consts::FRAC_1_SQRT_2;
    let way = if is_back {
        -FRAC_1_SQRT_2
    } else {
        FRAC_1_SQRT_2
    };
    let now = rotation.map(Millionths::value);
    let (i, j, k) = (axis, (axis + 1) % 3, (axis + 2) % 3);
    let mut to = [0.0; 4];
    to[i] = FRAC_1_SQRT_2 * now[i] + way * now[3];
    to[j] = FRAC_1_SQRT_2 * now[j] - way * now[k];
    to[k] = FRAC_1_SQRT_2 * now[k] + way * now[j];
    to[3] = FRAC_1_SQRT_2 * now[3] - way * now[i];
    // Of quarter turns alone there are only these parts. Without what rounding has
    // added to them, turning all the way around is no change.
    let exact = |part: f64| {
        let whole = [0.0, 0.5, FRAC_1_SQRT_2, 1.0];
        whole
            .map(|whole| whole * part.signum())
            .into_iter()
            .find(|it| (it - part).abs() < 1e-5)
    };
    let exactly = to.map(exact);
    match exactly {
        [Some(x), Some(y), Some(z), Some(w)] => kept([x, y, z, w]),
        _ => kept(to),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_quarters_about_an_axis_are_no_change() {
        for axis in 0..3 {
            let mut rotation = Correction::NONE.rotation;
            for _ in 0..4 {
                rotation = a_quarter_further(rotation, axis, false);
            }
            // The opposite of a rotation is the same one.
            assert_eq!(rotation, kept([0.0, 0.0, 0.0, -1.0]));
            let back = a_quarter_further(a_quarter_further(rotation, axis, true), axis, false);
            assert_eq!(back, rotation);
        }
    }

    /// Up goes to the front about X, and the front to its left about Y.
    #[test]
    fn a_quarter_goes_about_the_axis_of_the_world() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let tilted = a_quarter_further(Correction::NONE.rotation, 0, false);
        assert_eq!(tilted, kept([half, 0.0, 0.0, half]));
        let turned = a_quarter_further(tilted, 1, false);
        assert_eq!(turned, kept([0.5, 0.5, -0.5, 0.5]));
    }
}
