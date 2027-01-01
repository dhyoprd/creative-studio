//! The simple shapes, which `shapes/make.py` makes.

use studio_core::SimpleShape;

/// The `.glb` of `shape`.
pub fn simple_shape(shape: SimpleShape) -> &'static [u8] {
    match shape {
        SimpleShape::Floor => include_bytes!("../shapes/floor.glb"),
        SimpleShape::Box => include_bytes!("../shapes/box.glb"),
        SimpleShape::Cylinder => include_bytes!("../shapes/cylinder.glb"),
        SimpleShape::Ball => include_bytes!("../shapes/ball.glb"),
        SimpleShape::Figure => include_bytes!("../shapes/figure.glb"),
    }
}
