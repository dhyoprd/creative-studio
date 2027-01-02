//! The Inspector's account of a 3D Asset: what it is, how large beside a person, and
//! what corrects it in every Set.

use egui::{RichText, Sense, Ui, vec2};
use studio_core::api::Command;
use studio_core::{Asset, Correction};
use studio_render::AssetPicture;

use super::set_item::Boxes;
use super::{InspectorPanel, Outcome, Shown};
use crate::assets;
use crate::legible::aside;
use crate::pictures::Pictures;
use crate::rows::action;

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
        pictures: &mut Pictures<'_>,
        out: &mut Outcome,
    ) {
        ui.label(RichText::new(&asset.name).strong());
        ui.horizontal_wrapped(|ui| assets::facts(ui, asset));
        let width = ui.available_width().min(PICTURE.x);
        let size = vec2(width, width * PICTURE.y / PICTURE.x);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        if pictures.show(ui, area, asset, &AssetPicture::beside_a_person(asset)) {
            aside(ui, "The person beside it is 1.75 m high.");
        }

        ui.label(RichText::new("Correction").strong());
        aside(ui, "In every Set that has it. Its file stays as it is.");
        let boxes = Boxes {
            of: "Asset",
            id: ui.make_persistent_id(("the correction of", asset.id)),
        };
        let now = asset.correction;
        let scale = self.number(ui, boxes, ("Scale", "×"), now.scale, out);
        let quarter = quarters(ui, now).map(|to| to.rotation);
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

/// Buttons that turn what `now` corrects a quarter further about each axis. Returns
/// what the one that was clicked makes of it.
fn quarters(ui: &mut Ui, now: Correction) -> Option<Correction> {
    let mut to = None;
    for (axis, (name, about)) in AXES.into_iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("About {name}")).on_hover_text(about);
            for (text, quarters) in [("−90°", -1), ("+90°", 1)] {
                if action(ui, text, &format!("Turn {text} about {name}")).clicked() {
                    to = Some(now.turned_on(axis, quarters));
                }
            }
        });
    }
    to
}
