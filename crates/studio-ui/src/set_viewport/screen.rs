//! The picture in the Set Viewport: `studio-render` draws it on the device
//! that egui is on too, and egui is told of its texture whenever it is a new
//! one.

use std::path::PathBuf;

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::TextureId;
use studio_core::{BlobHash, SetItemId};
use studio_render::{PieceState, RenderError, SetRenderer, SetView};

/// The hold on the renderer, and on egui for the texture it draws into.
pub(crate) struct Screen {
    /// `None` where egui has no GPU renderer of its own to register with.
    render_state: Option<RenderState>,
    /// Made when a Set is first shown.
    renderer: Option<SetRenderer>,
    registered: Option<(TextureId, wgpu::Texture)>,
}

impl Screen {
    pub(crate) fn new(render_state: Option<RenderState>) -> Screen {
        Screen {
            render_state,
            renderer: None,
            registered: None,
        }
    }

    /// A texture `size` pixels large with `view` in it. `file` says where the bytes
    /// of an Asset are, once that is known, and `ctx` is woken when there is
    /// more to be seen.
    pub(super) fn show(
        &mut self,
        view: &SetView,
        size: (u32, u32),
        file: impl Fn(&BlobHash) -> Option<PathBuf>,
        ctx: &egui::Context,
    ) -> Result<TextureId, RenderError> {
        let Some(state) = &self.render_state else {
            let reason = "the window isn't drawn by it".to_owned();
            return Err(RenderError::NoDevice { reason });
        };
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            none => {
                let ctx = ctx.clone();
                none.insert(SetRenderer::new(move || ctx.request_repaint())?)
            }
        };
        let texture = renderer.draw(view, size, file)?;
        if let Some((id, known)) = &self.registered
            && known == texture
        {
            return Ok(*id);
        }
        let seen = texture.create_view(&Default::default());
        let mut egui = state.renderer.write();
        let filter = wgpu::FilterMode::Linear;
        let id = match &self.registered {
            Some((id, _)) => {
                egui.update_egui_texture_from_wgpu_texture(&state.device, &seen, filter, *id);
                *id
            }
            None => egui.register_native_texture(&state.device, &seen, filter),
        };
        self.registered = Some((id, texture.clone()));
        Ok(id)
    }

    /// What is to be seen of each Set Piece in the last picture.
    pub(super) fn drawn(&self) -> &[(SetItemId, PieceState)] {
        self.renderer.as_ref().map_or(&[], SetRenderer::drawn)
    }
}
