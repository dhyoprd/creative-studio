//! PROTOTYPE studio-wasm: Plugin host (ADR-0016). Depends on studio-core only.
//! Loads a package, checks it, and hands back node types. It cannot build Shader
//! Node executors (that is studio-render), so it returns those as declarations.
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use studio_core::graph::ParamValue;
use studio_core::ids::*;
use studio_core::media::FrameRequest;
use studio_core::registry::*;
use studio_core::tensor::*;
use studio_core::{err, Error, Result};

#[derive(Deserialize)]
struct Package {
    manifest: Manifest,
    /// Fake: names an exported guest function instead of carrying a component.
    component: Option<String>,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    wit: String,
    nodes: Vec<NodeDecl>,
}

#[derive(Deserialize)]
struct NodeDecl {
    name: String,
    kind: String, // "wasm" | "shader"
    params: BTreeMap<String, f64>,
    memory_mib: Option<u32>,
    wgsl: Option<String>,
}

pub struct ShaderNodeDecl {
    pub descriptor: NodeTypeDescriptor,
    pub wgsl: String,
    pub param_names: Vec<String>,
}

pub struct LoadedPlugin {
    pub id: PluginId,
    pub package: BlobHash,
    pub wasm_nodes: Vec<(NodeTypeDescriptor, Arc<dyn Executor>)>,
    pub shader_nodes: Vec<ShaderNodeDecl>,
}

pub fn load(bytes: &[u8]) -> Result<LoadedPlugin> {
    let pkg: Package = serde_json::from_slice(bytes).map_err(|e| Error(e.to_string()))?;
    if pkg.manifest.wit != "studio:plugin@0.1.0" {
        return err(format!("unsupported world {}", pkg.manifest.wit));
    }
    let id = PluginId(pkg.manifest.id.clone());
    let package = BlobHash::of(bytes); // version = hash of the whole package
    let mut out = LoadedPlugin { id: id.clone(), package, wasm_nodes: vec![], shader_nodes: vec![] };
    for n in pkg.manifest.nodes {
        let descriptor = NodeTypeDescriptor {
            id: NodeTypeId(format!("plugin:{}/{}", id, n.name)),
            version: NodeVersion::Plugin { plugin: id.clone(), package },
            inputs: vec![port("in", PortType::Frames)],
            outputs: vec![port("out", PortType::Video)],
            params: n.params.iter().map(|(k, v)| (k.clone(), ParamValue::Float(*v))).collect(),
            cost: CostClass::Cheap,
            capability: None, // Plugins never submit Jobs
        };
        match n.kind.as_str() {
            "wasm" => {
                // check the component exports what the manifest declares
                if pkg.component.as_deref() != Some(n.name.as_str()) {
                    return err(format!("component does not export {}", n.name));
                }
                let cap = n.memory_mib.unwrap_or(1024).min(4096);
                out.wasm_nodes.push((descriptor, Arc::new(WasmNode { export: n.name, memory_mib: cap, instances: AtomicU64::new(0) })));
            }
            "shader" => {
                let file = n.wgsl.ok_or(Error("shader node needs wgsl".into()))?;
                let wgsl = pkg.files.get(&file).cloned().ok_or(Error(format!("missing {file}")))?;
                out.shader_nodes.push(ShaderNodeDecl { descriptor, wgsl, param_names: n.params.keys().cloned().collect() });
            }
            k => return err(format!("unknown node kind {k}")),
        }
    }
    Ok(out)
}

/// A CPU Wasm Node. Fresh instance per execution; deterministic imports only.
pub struct WasmNode {
    pub export: String,
    pub memory_mib: u32,
    pub instances: AtomicU64,
}

/// Host-owned `frame` resource as the guest sees it: region copies only.
struct FrameResource<'a> {
    frame: &'a Frame,
    copied: usize,
}

impl FrameResource<'_> {
    fn read_rows(&mut self, y0: usize, rows: usize) -> Vec<u8> {
        let bytes = self.frame.data.host_bytes().expect("host-staged");
        let stride = self.frame.width as usize * 3;
        let r = bytes[y0 * stride..((y0 + rows) * stride).min(bytes.len())].to_vec();
        self.copied += r.len();
        r
    }
}

impl Executor for WasmNode {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values> {
        let input = inputs.get(&PortName::from("in")).ok_or(Error("no input".into()))?.media()?;
        let n = self.instances.fetch_add(1, Ordering::Relaxed) + 1; // fresh Store per execution
        let mut rng = ctx.seed; // random import seeded from the Node's seed
        let out = ctx.map_frames(input, FrameRequest { format: PixelFormat::Rgb8, max_size: None }, |f| {
            // Frames from media are host already; GPU Frames would need ctx.to_host
            // (render's stager) before the guest can region-copy.
            let f = ctx.to_host(f)?;
            let mut res = FrameResource { frame: &f, copied: 0 };
            let mut px = vec![];
            for y in (0..f.height as usize).step_by(2) {
                px.extend(res.read_rows(y, 2).into_iter().map(|b| 255 - b)); // guest "invert"
            }
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let shape = f.data.shape.clone();
            Ok(Frame { data: TensorHandle::host(px, DType::U8, shape), ..f.clone() })
        })?;
        let _ = (n, rng);
        Ok([("out".into(), Value::Media(out))].into())
    }
}
