//! The picture in the Set Viewport: `studio-render` draws it on the device
//! that egui is on too, and egui is told of its texture whenever it is a new
//! one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::TextureId;
use studio_core::{BlobHash, MediaReader, ResolvedSetPiece};
use studio_render::{DrawState, Pictured, Portrait, RenderError, SetRenderer, SetView};

use crate::portraits::Seen;

/// How many pictures of Assets are kept beside those in sight.
const PORTRAITS: usize = 200;

/// The hold on the renderer, and on egui for the texture it draws into.
pub(crate) struct Screen {
    /// `None` where egui has no GPU renderer of its own to register with.
    render_state: Option<RenderState>,
    /// Reads the pictures of environments.
    media: Arc<dyn MediaReader>,
    /// Made when a Set is first shown.
    renderer: Option<SetRenderer>,
    registered: Option<(TextureId, wgpu::Texture)>,
    /// Whether it was asked for a picture since [`Screen::end_frame`].
    is_shown: bool,
    /// The pictures of Assets, by what is in each and how many pixels large it is.
    portraits: HashMap<(Portrait, (u32, u32)), Kept>,
}

/// A picture that egui knows of.
struct Kept {
    id: TextureId,
    /// Whether it was asked for since [`Screen::end_frame`].
    is_shown: bool,
}

impl Screen {
    pub(crate) fn new(render_state: Option<RenderState>, media: Arc<dyn MediaReader>) -> Screen {
        Screen {
            render_state,
            media,
            renderer: None,
            registered: None,
            is_shown: false,
            portraits: HashMap::new(),
        }
    }

    /// The picture `of` an Asset, `size` pixels large. `file` says where the bytes of
    /// the Asset are, once that is known, and `ctx` is woken when they are read.
    pub(crate) fn portrait(
        &mut self,
        of: &Portrait,
        size: (u32, u32),
        file: Option<Result<PathBuf, String>>,
        ctx: &egui::Context,
    ) -> Result<Seen, RenderError> {
        let which = (of.clone(), size);
        if let Some(kept) = self.portraits.get_mut(&which) {
            kept.is_shown = true;
            return Ok(Seen::Drawn(kept.id));
        }
        let state = known_to_egui(&self.render_state)?;
        let renderer = made(&mut self.renderer, &self.media, ctx)?;
        let texture = match renderer.portrait(of, size, file)? {
            Pictured::Drawn(texture) => texture,
            Pictured::Waiting => return Ok(Seen::Waiting),
            Pictured::Refused(why) => return Ok(Seen::Refused(why)),
        };
        let seen = texture.create_view(&Default::default());
        let filter = wgpu::FilterMode::Linear;
        let mut egui = state.renderer.write();
        let id = egui.register_native_texture(&state.device, &seen, filter);
        drop(egui);
        let kept = Kept { id, is_shown: true };
        self.portraits.insert(which, kept);
        Ok(Seen::Drawn(id))
    }

    /// A texture `size` pixels large with `view` in it. `file` says where the bytes
    /// of an Asset are, once that is known, and `ctx` is woken when there is
    /// more to be seen.
    pub(super) fn show(
        &mut self,
        view: &SetView,
        size: (u32, u32),
        file: impl Fn(&BlobHash) -> Option<Result<PathBuf, String>>,
        ctx: &egui::Context,
    ) -> Result<TextureId, RenderError> {
        self.is_shown = true;
        let state = known_to_egui(&self.render_state)?;
        let renderer = made(&mut self.renderer, &self.media, ctx)?;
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

    /// The Set Pieces in the last picture, and what is to be seen of each.
    pub(super) fn drawn(&self) -> impl Iterator<Item = (&ResolvedSetPiece, &DrawState)> {
        self.renderer.iter().flat_map(SetRenderer::drawn)
    }

    /// What is to be seen of the picture of the environment in the last picture, if
    /// it has one.
    pub(super) fn environment(&self) -> Option<&DrawState> {
        self.renderer.as_ref()?.environment()
    }

    /// What was drawn last, if anything was.
    pub(super) fn picture(&self) -> Option<&SetRenderer> {
        self.renderer.as_ref()
    }

    /// Keeps nothing of the picture on the GPU if it wasn't in this frame, and only so
    /// many of Assets that weren't.
    pub(crate) fn end_frame(&mut self) {
        let is_crowded = self.portraits.len() > PORTRAITS;
        if let (true, Some(state)) = (is_crowded, &self.render_state) {
            let mut egui = state.renderer.write();
            self.portraits.retain(|_, kept| {
                if !kept.is_shown {
                    egui.free_texture(&kept.id);
                }
                kept.is_shown
            });
        }
        for kept in self.portraits.values_mut() {
            kept.is_shown = false;
        }
        if !std::mem::take(&mut self.is_shown)
            && let Some(renderer) = &mut self.renderer
        {
            renderer.clear();
        }
    }
}

/// What egui draws with, if that is a GPU.
fn known_to_egui(state: &Option<RenderState>) -> Result<&RenderState, RenderError> {
    state.as_ref().ok_or_else(|| RenderError::NoDevice {
        reason: "the window isn't drawn by it".to_owned(),
    })
}

/// The renderer, which is made when it is first needed.
fn made<'a>(
    renderer: &'a mut Option<SetRenderer>,
    media: &Arc<dyn MediaReader>,
    ctx: &egui::Context,
) -> Result<&'a mut SetRenderer, RenderError> {
    match renderer {
        Some(renderer) => Ok(renderer),
        none => {
            let ctx = ctx.clone();
            Ok(none.insert(SetRenderer::new(media.clone(), move || {
                ctx.request_repaint()
            })?))
        }
    }
}
