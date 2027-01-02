//! Engine: owns the wgpu device, compositing and viewports (ADR-0011).

mod compositor;
mod display;
mod light;
mod made_once;
mod meshes;
mod preview;
mod renderer;
mod set_view;
mod sky;
mod solid;
mod splats;
mod three_d;
mod uploads;
mod view;

pub use compositor::Compositor;
pub use meshes::set_piece_id_color;
pub use preview::{Ring, TextureRegistry};
pub use renderer::{RenderError, Renderer, SharedDevice, shared_device, shared_device_for};
pub use set_view::{
    AssetPicture, DrawState, Eye, FilmError, FilmPasses, Pictured, SetFilm, SetRenderer, SetView,
    Target, light_position,
};
pub use three_d::{Gaussian, Mesh, PictureMesh, Splat, Surface, ThreeD, Vertex};
pub use view::{LENS_REACH, Matrix, Orbit, View};
