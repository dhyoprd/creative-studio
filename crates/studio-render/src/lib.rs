//! Engine: owns the wgpu device, compositing and viewports (ADR-0011).

mod compositor;
mod display;
mod meshes;
mod preview;
mod renderer;
mod set_view;
mod three_d;
mod uploads;
mod view;

pub use compositor::Compositor;
pub use preview::{Ring, TextureRegistry};
pub use renderer::{RenderError, Renderer, SharedDevice, shared_device, shared_device_for};
pub use set_view::{Eye, PieceState, SetRenderer, SetView};
pub use three_d::{Gaussian, Mesh, Splat, Surface, ThreeD, Vertex};
pub use view::{Matrix, Orbit, View};
