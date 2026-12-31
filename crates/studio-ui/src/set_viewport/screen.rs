//! The picture in the Set Viewport: `studio-render` draws it on the device
//! that egui is on too, and egui is told of its texture whenever it is a new
//! one.

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::TextureId;
use studio_render::{RenderError, SetRenderer, SetView};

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

    /// A texture `size` pixels large with `view` in it.
    pub(super) fn show(
        &mut self,
        view: &SetView,
        size: (u32, u32),
    ) -> Result<TextureId, RenderError> {
        let Some(state) = &self.render_state else {
            let reason = "the window isn't drawn by it".to_owned();
            return Err(RenderError::NoDevice { reason });
        };
        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            none => none.insert(SetRenderer::new()?),
        };
        let texture = renderer.draw(view, size)?;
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
}
