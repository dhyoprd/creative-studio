//! PROTOTYPE studio-agent (orchestration): drafts graphs as commands, naming node
//! types by registry id only, so it has no compile-time edge to features (ADR-0003).
use std::collections::BTreeMap;
use studio_core::api::Command;
use studio_core::camera::*;
use studio_core::graph::*;
use studio_core::time::Rational;

pub fn draft_shot(shot: &str, script_line: &str) -> Vec<Command> {
    let state = |z: f32, focal: f32| CameraState { position: [0.0, 1.6, z], orientation: [0.0, 0.0, 0.0, 1.0], focal_mm: focal, sensor_mm: [36.0, 24.0], focus_m: 3.0, f_stop: Some(2.8) };
    let camera = CameraPath { keys: vec![
        CameraKey { t: Rational::ZERO, state: state(5.0, 35.0) },
        CameraKey { t: Rational::secs(4), state: state(2.0, 50.0) },
    ] };
    let node = |id: &str, ty: &str, params: Vec<(&str, ParamValue)>, output: bool| Command::AddNode {
        shot: shot.into(),
        node: GraphNode { id: id.into(), node_type: ty.into(), params: params.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>(), seed: 42, output, pin_endpoint: None },
    };
    vec![
        Command::CreateShot { shot: shot.into() },
        node("gen", "vfx.generate_shot", vec![("prompt", ParamValue::Text(script_line.into())), ("camera", ParamValue::Camera(camera))], false),
        node("depth", "editing.depth_pass", vec![], true),
        Command::Connect { shot: shot.into(), edge: Edge { from: PortRef { node: "gen".into(), port: "video".into() }, to: PortRef { node: "depth".into(), port: "in".into() } } },
    ]
}
