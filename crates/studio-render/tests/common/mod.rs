//! What several of the render checks share.

// Each check uses its own part of it.
#![allow(dead_code)]

pub mod panorama;
pub mod splats;
pub mod studio;

use serde::Deserialize;
use studio_core::{Format, Framing, Millionths, Sensor};

#[derive(Deserialize)]
struct Golden {
    framings: Vec<Framed>,
}

#[derive(Deserialize)]
pub struct Framed {
    pub sensor: Sensor,
    pub focal_length: Millionths,
    pub format: Format,
    pub framing: Framing,
}

/// What core's evaluator is tested against, worked out by another program.
pub fn framings() -> Vec<Framed> {
    let table = include_str!("../../../studio-core/tests/fixtures/camera.json");
    serde_json::from_str::<Golden>(table).unwrap().framings
}
