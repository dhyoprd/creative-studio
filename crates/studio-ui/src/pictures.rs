//! The pictures of 3D Assets: each is drawn by the renderer of the Set Viewport when
//! it is first in sight, and kept while it may be again.

use std::collections::HashMap;

use egui::{Rect, Role, Sense, Shape, TextureId, Ui, WidgetInfo, pos2};
use studio_core::{Asset, MediaKind};
use studio_render::{AssetPicture, Pictured, RenderError};

use crate::set_viewport::{Files, Screen};

/// How many pictures there may be before those that are out of sight go.
const MAX_PICTURES: usize = 200;

/// The pictures that were drawn, by what is in each and how many pixels large it is.
#[derive(Default)]
pub(crate) struct Drawn(HashMap<(AssetPicture, (u32, u32)), Kept>);

/// A picture that egui knows of.
struct Kept {
    texture: TextureId,
    /// Whether it was asked for since [`Drawn::end_frame`].
    is_shown: bool,
}

/// What it takes to draw one.
pub(crate) struct Pictures<'a> {
    pub(crate) files: &'a mut Files,
    pub(crate) screen: &'a mut Screen,
    pub(crate) drawn: &'a mut Drawn,
}

impl Drawn {
    /// Lets go of what wasn't in this frame, once there is too much.
    pub(crate) fn end_frame(&mut self, screen: &Screen) {
        if self.0.len() > MAX_PICTURES {
            let gone = self.0.extract_if(|_, kept| !kept.is_shown);
            screen.forget(gone.map(|(_, kept)| kept.texture));
        }
        for kept in self.0.values_mut() {
            kept.is_shown = false;
        }
    }
}

impl Pictures<'_> {
    /// Draws `of`, a picture of `asset`, into `area`, or as long as there is none a
    /// sign of what `asset` is. Returns whether there is one.
    pub(crate) fn show(&mut self, ui: &Ui, area: Rect, asset: &Asset, of: &AssetPicture) -> bool {
        if !ui.is_rect_visible(area) {
            return true;
        }
        let found = self.found(ui, area, asset, of);
        let found = found.unwrap_or_else(|error| Pictured::Refused(error.to_string()));
        let id = ui.make_persistent_id(("the picture of", asset.id));
        let response = ui.interact(area, id, Sense::hover());
        let is_drawn = matches!(found, Pictured::Drawn(_));
        response.widget_info(|| {
            let what = if is_drawn { "Picture" } else { "No picture" };
            WidgetInfo::labeled(Role::Image, true, format!("{what} of {}", asset.name))
        });
        match found {
            Pictured::Drawn(texture) => {
                let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                let image = egui::Image::new((texture, area.size())).uv(whole);
                image.corner_radius(3.0).paint_at(ui, area);
            }
            Pictured::Waiting => placeholder(ui, area, asset.kind()),
            Pictured::Refused(why) => {
                placeholder(ui, area, asset.kind());
                response.on_hover_text(why);
            }
        }
        is_drawn
    }

    fn found(
        &mut self,
        ui: &Ui,
        area: Rect,
        asset: &Asset,
        of: &AssetPicture,
    ) -> Result<Pictured<TextureId>, RenderError> {
        let sharpness = ui.ctx().pixels_per_point();
        let pixels = |side: f32| (side * sharpness).round().max(1.0) as u32;
        let size = (pixels(area.width()), pixels(area.height()));
        let which = (of.clone(), size);
        if let Some(kept) = self.drawn.0.get_mut(&which) {
            kept.is_shown = true;
            return Ok(Pictured::Drawn(kept.texture));
        }
        self.files.want_asset(asset);
        let file = self.files.at(&asset.blob);
        let (state, renderer) = self.screen.lend(ui.ctx())?;
        let found = renderer.picture_asset(of, size, file)?;
        Ok(found.map(|texture| {
            let seen = texture.create_view(&Default::default());
            let filter = eframe::egui_wgpu::wgpu::FilterMode::Linear;
            let mut egui = state.renderer.write();
            let texture = egui.register_native_texture(&state.device, &seen, filter);
            let is_shown = true;
            self.drawn.0.insert(which, Kept { texture, is_shown });
            texture
        }))
    }
}

/// A box for a mesh, and for a splat some of what it is made of.
fn placeholder(ui: &Ui, area: Rect, kind: MediaKind) {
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
