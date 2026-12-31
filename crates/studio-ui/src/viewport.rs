//! The Preview Viewport (ADR-0011): it shows the latest Preview of the
//! selected Shot's Run. An event names a frame stream and carries no pixels;
//! in this process the stream resolves, through `studio-render`'s texture
//! registry, to a ring of three display textures. Each is registered with
//! egui once, and the viewport swaps between their `TextureId`s as Frames
//! are shown, so nothing is rebound per frame.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use eframe::egui_wgpu::{RenderState, wgpu};
use egui::{Color32, Rect, Sense, TextureId, Ui, Vec2, pos2, vec2};
use studio_core::api::Event;
use studio_core::{Format, FrameStreamId, Owner, Rational, RunId, ShotId};
use studio_render::{Ring, TextureRegistry};

use crate::Panel;

/// What the open project's Runs have previewed: for each Shot, the stream of
/// the latest Preview of its latest Run to preview one.
#[derive(Debug, Default)]
pub(crate) struct Previews {
    /// The Shot of each Run in progress.
    runs: BTreeMap<RunId, ShotId>,
    latest: BTreeMap<ShotId, (RunId, FrameStreamId)>,
}

impl Previews {
    /// Takes in what an event says, if it is about Previews.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::RunStarted {
                run,
                owner: Owner::Shot(shot),
                ..
            } => {
                self.runs.insert(*run, *shot);
            }
            Event::Preview { run, stream, .. } => {
                if let Some(&shot) = self.runs.get(run) {
                    self.latest.insert(shot, (*run, *stream));
                }
            }
            Event::RunFinished { run, .. } => {
                self.runs.remove(run);
            }
            _ => {}
        }
    }

    /// The stream of `shot`'s latest Preview.
    pub(crate) fn of(&self, shot: ShotId) -> Option<FrameStreamId> {
        self.latest.get(&shot).map(|&(_, stream)| stream)
    }

    /// The stream of `shot`'s latest Preview while its Run is in progress.
    pub(crate) fn live(&self, shot: ShotId) -> Option<FrameStreamId> {
        let (run, stream) = self.latest.get(&shot)?;
        self.runs.contains_key(run).then_some(*stream)
    }

    /// Every stream a Shot still shows.
    pub(crate) fn streams(&self) -> impl Iterator<Item = FrameStreamId> {
        self.latest.values().map(|&(_, stream)| stream)
    }
}

/// The viewport's hold on the registry, and on egui for the textures it
/// draws.
pub(crate) struct Viewport {
    registry: Arc<TextureRegistry>,
    /// `None` where egui has no GPU renderer of its own to register with.
    render_state: Option<RenderState>,
    registered: BTreeMap<FrameStreamId, [TextureId; 3]>,
    /// How many textures were ever registered.
    registrations: usize,
}

impl Viewport {
    /// A viewport on `registry`, repainting `ctx` whenever it shows a Frame.
    pub(crate) fn new(
        registry: Arc<TextureRegistry>,
        render_state: Option<RenderState>,
        ctx: &egui::Context,
    ) -> Viewport {
        let ctx = ctx.clone();
        registry.on_present(move || ctx.request_repaint());
        Viewport {
            registry,
            render_state,
            registered: BTreeMap::new(),
            registrations: 0,
        }
    }

    /// How many textures were registered with egui, ever.
    pub(crate) fn registrations(&self) -> usize {
        self.registrations
    }

    /// Whether the registry still holds `stream`'s ring.
    pub(crate) fn is_showing(&self, stream: FrameStreamId) -> bool {
        self.registry.holds(stream)
    }

    /// The time of the latest Frame of `stream`.
    pub(crate) fn showing_at(&self, stream: FrameStreamId) -> Option<Rational> {
        self.registry.showing_at(stream)
    }

    /// Lets go of the textures of every stream not in `wanted`, so that a
    /// Shot's older Previews don't stay registered.
    pub(crate) fn keep_only(&mut self, wanted: impl Iterator<Item = FrameStreamId>) {
        // A stream the registry let go of has nothing left to draw.
        let wanted: BTreeSet<_> = wanted.filter(|&stream| self.is_showing(stream)).collect();
        let Some(state) = &self.render_state else {
            return;
        };
        let gone: Vec<_> = self
            .registered
            .keys()
            .filter(|stream| !wanted.contains(stream))
            .copied()
            .collect();
        for stream in gone {
            if let Some(ids) = self.registered.remove(&stream) {
                let mut renderer = state.renderer.write();
                ids.iter().for_each(|id| renderer.free_texture(id));
            }
        }
    }

    /// Draws `stream`'s latest Frame in the room `ui` has, letterboxed to
    /// `format`'s shape; or says there is nothing to play.
    pub(crate) fn show(&mut self, ui: &mut Ui, stream: Option<FrameStreamId>, format: Format) {
        let Some((frame, _)) = stream.and_then(|stream| self.latest(stream)) else {
            ui.centered_and_justified(|ui| ui.heading(Panel::PreviewViewport.empty_heading()));
            return;
        };
        let (room, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let picture = letterboxed(room, format);
        ui.painter().rect_filled(room, 0.0, Color32::BLACK);
        ui.painter().image(
            frame,
            picture,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    /// `stream`'s latest Frame, and its size in pixels.
    pub(crate) fn latest(&mut self, stream: FrameStreamId) -> Option<(TextureId, Vec2)> {
        let ring = self.registry.ring(stream)?;
        let slot = ring.latest()?;
        let size = ring.textures()[slot].size();
        let id = self.textures_of(stream, &ring)?[slot];
        Some((id, vec2(size.width as f32, size.height as f32)))
    }

    /// `stream`'s three textures in egui, registered the first time.
    fn textures_of(&mut self, stream: FrameStreamId, ring: &Ring) -> Option<[TextureId; 3]> {
        if let Some(ids) = self.registered.get(&stream) {
            return Some(*ids);
        }
        let state = self.render_state.as_ref()?;
        let mut renderer = state.renderer.write();
        let ids = ring.textures().each_ref().map(|texture| {
            let view = texture.create_view(&Default::default());
            renderer.register_native_texture(&state.device, &view, wgpu::FilterMode::Linear)
        });
        self.registrations += ids.len();
        self.registered.insert(stream, ids);
        Some(ids)
    }
}

/// The largest rectangle of `format`'s shape centred in `room`.
pub(crate) fn letterboxed(room: Rect, format: Format) -> Rect {
    let aspect = format.width() as f32 / format.height() as f32;
    let size = if room.width() / room.height() > aspect {
        vec2(room.height() * aspect, room.height())
    } else {
        vec2(room.width(), room.width() / aspect)
    };
    Rect::from_center_size(room.center(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_fitted_whole_and_centred_in_the_room() {
        let vertical = Format::new(1080, 1920).unwrap();
        let wide_room = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        let picture = letterboxed(wide_room, vertical);
        assert_eq!(picture.height(), 300.0);
        assert!((picture.width() - 168.75).abs() < 1e-3);
        assert_eq!(picture.center(), wide_room.center());

        let tall_room = Rect::from_min_size(pos2(10.0, 20.0), vec2(90.0, 400.0));
        let picture = letterboxed(tall_room, vertical);
        assert_eq!(picture.width(), 90.0);
        assert!((picture.height() - 160.0).abs() < 1e-3);
    }

    #[test]
    fn the_latest_preview_of_a_shots_run_is_what_its_shot_shows() {
        use studio_core::ProjectId;
        let (project, shot) = (ProjectId(1), ShotId(2));
        let mut previews = Previews::default();
        let preview = |run, stream| Event::Preview {
            project,
            run: RunId(run),
            node: studio_core::NodeId(1),
            stream: FrameStreamId(stream),
            pts: studio_core::Rational::ZERO,
        };

        // A Run nobody told us started is about no Shot.
        previews.event(&preview(1, 10));
        assert_eq!(previews.of(shot), None);

        previews.event(&Event::RunStarted {
            project,
            run: RunId(1),
            owner: shot.into(),
            est_cost_usd: 0.0,
        });
        previews.event(&preview(1, 10));
        previews.event(&preview(1, 11));
        assert_eq!(previews.of(shot), Some(FrameStreamId(11)));
    }
    /// A playback that is over holds its last frame, but a Run's Preview is
    /// what to watch while the Run goes on.
    #[test]
    fn a_preview_is_live_until_its_run_finishes() {
        use studio_core::ProjectId;
        use studio_core::api::RunOutcome;
        let (project, shot, run) = (ProjectId(1), ShotId(2), RunId(1));
        let mut previews = Previews::default();
        previews.event(&Event::RunStarted {
            project,
            run,
            owner: shot.into(),
            est_cost_usd: 0.0,
        });
        assert_eq!(previews.live(shot), None);

        previews.event(&Event::Preview {
            project,
            run,
            node: studio_core::NodeId(1),
            stream: FrameStreamId(10),
            pts: studio_core::Rational::ZERO,
        });
        assert_eq!(previews.live(shot), Some(FrameStreamId(10)));

        previews.event(&Event::RunFinished {
            project,
            run,
            outcome: RunOutcome::Cancelled,
            take: None,
        });
        assert_eq!(previews.live(shot), None);
        assert_eq!(previews.of(shot), Some(FrameStreamId(10)));
    }
}
