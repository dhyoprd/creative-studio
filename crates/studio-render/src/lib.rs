//! Engine: owns the wgpu device, compositing and viewports (ADR-0011).

mod compositor;
mod display;
mod preview;
mod renderer;
mod set_view;

pub use compositor::Compositor;
pub use preview::{Ring, TextureRegistry};
pub use renderer::{RenderError, Renderer, SharedDevice, shared_device, shared_device_for};
pub use set_view::{Eye, Matrix, Orbit, SetRenderer, SetView, View};
