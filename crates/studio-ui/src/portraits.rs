//! The pictures of 3D Assets: each is drawn by the renderer of the Set Viewport when
//! it is first in sight, and kept while it may be again.

use egui::{Rect, Role, Sense, Shape, Ui, WidgetInfo, pos2};
use studio_core::{Asset, MediaKind};
use studio_render::Portrait;

use crate::set_viewport::{Files, Screen};

/// What it takes to draw one.
pub(crate) struct Portraits<'a> {
    pub(crate) files: &'a mut Files,
    pub(crate) screen: &'a mut Screen,
}

/// What is known of a picture.
pub(crate) enum Seen {
    Waiting,
    Drawn(egui::TextureId),
    Refused(String),
}

impl Portraits<'_> {
    /// Draws `of`, a picture of `asset`, into `area`, or as long as there is none a
    /// sign of what `asset` is.
    pub(crate) fn show(&mut self, ui: &Ui, area: Rect, asset: &Asset, of: &Portrait) {
        if !ui.is_rect_visible(area) {
            return;
        }
        let seen = match asset.kind() {
            MediaKind::Mesh => self.seen(ui, area, asset, of),
            _ => Seen::Refused("There are no pictures of splats yet".to_owned()),
        };
        let id = ui.make_persistent_id(("the picture of", asset.id));
        let response = ui.interact(area, id, Sense::hover());
        let name = match &seen {
            Seen::Drawn(texture) => {
                let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                let image = egui::Image::new((*texture, area.size())).uv(whole);
                image.corner_radius(3.0).paint_at(ui, area);
                format!("Picture of {}", asset.name)
            }
            Seen::Waiting | Seen::Refused(_) => {
                sign(ui, area, asset.kind());
                format!("No picture of {}", asset.name)
            }
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, name.clone()));
        if let Seen::Refused(why) = seen {
            response.on_hover_text(why);
        }
    }

    fn seen(&mut self, ui: &Ui, area: Rect, asset: &Asset, of: &Portrait) -> Seen {
        self.files.want_asset(asset);
        let sharpness = ui.ctx().pixels_per_point();
        let pixels = [area.width(), area.height()];
        let [width, height] = pixels.map(|side| (side * sharpness).round().max(1.0) as u32);
        let file = self.files.at(&asset.blob);
        let found = (self.screen).portrait(of, (width, height), file, ui.ctx());
        found.unwrap_or_else(|error| Seen::Refused(error.to_string()))
    }
}

/// A box for a mesh, and for a splat some of what it is made of.
fn sign(ui: &Ui, area: Rect, kind: MediaKind) {
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 3.0, ui.visuals().extreme_bg_color);
    let colour = ui.visuals().weak_text_color();
    let size = area.width().min(area.height()) / 2.0;
    let at = |x: f32, y: f32| area.center() + egui::vec2(x, y) * size;
    if kind == MediaKind::Splat {
        for (x, y, share) in [
            (-0.25, 0.05, 0.26),
            (0.2, -0.2, 0.2),
            (0.25, 0.3, 0.24),
            (-0.1, -0.45, 0.13),
            (-0.5, -0.25, 0.1),
            (-0.35, 0.5, 0.12),
            (0.55, 0.0, 0.1),
        ] {
            painter.circle_filled(at(x, y), share * size, colour.gamma_multiply(0.6));
        }
        return;
    }
    let stroke = egui::Stroke::new(1.5, colour);
    let middle = at(0.0, -0.05);
    let corners = [
        at(0.0, -0.6),
        at(0.5, -0.32),
        at(0.5, 0.28),
        at(0.0, 0.55),
        at(-0.5, 0.28),
        at(-0.5, -0.32),
    ];
    painter.add(Shape::closed_line(corners.to_vec(), stroke));
    for corner in [1, 3, 5] {
        painter.line_segment([middle, corners[corner]], stroke);
    }
}
