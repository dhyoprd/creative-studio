//! One virtual camera per Set; glTF axes, physical lens, one evaluator (ADR-0010).
use crate::time::Rational;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraState {
    /// Meters, glTF world: right-handed, Y-up, camera looks down -Z.
    pub position: [f32; 3],
    pub orientation: [f32; 4],
    pub focal_mm: f32,
    pub sensor_mm: [f32; 2],
    pub focus_m: f32,
    pub f_stop: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraKey {
    /// Shot-local, independent of frame rate.
    pub t: Rational,
    pub state: CameraState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPath {
    pub keys: Vec<CameraKey>,
}

impl CameraPath {
    /// The single evaluator used by the render preview and every ML payload.
    /// (Spike: linear position, log focal length; real one splines + slerps.)
    pub fn evaluate(&self, t: Rational) -> CameraState {
        let k = &self.keys;
        if k.len() == 1 || !k[0].t.lt(t) {
            return k[0].state;
        }
        for w in k.windows(2) {
            if t.lt(w[1].t) {
                let a = &w[0];
                let b = &w[1];
                let u = ((t.to_f64_lossy() - a.t.to_f64_lossy())
                    / (b.t.to_f64_lossy() - a.t.to_f64_lossy())) as f32;
                let mut s = a.state;
                for i in 0..3 {
                    s.position[i] = a.state.position[i] * (1.0 - u) + b.state.position[i] * u;
                }
                s.focal_mm = (a.state.focal_mm.ln() * (1.0 - u) + b.state.focal_mm.ln() * u).exp();
                return s;
            }
        }
        k.last().unwrap().state
    }
}
