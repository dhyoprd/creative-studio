//! PROTOTYPE studio-app: the composition root (ADR-0003). The only crate that sees
//! every engine; it injects engine impls into core traits and registers executors.
//! Run: `cargo run -p studio-app` (scenario) or `cargo run -p studio-app --bin tiers`.
use std::sync::atomic::Ordering;
use std::sync::Arc;
use studio_core::api::*;
use studio_core::graph::*;
use studio_core::ids::*;
use studio_core::media::*;
use studio_core::provider::*;
use studio_core::registry::*;
use studio_core::tensor::PixelFormat;
use studio_core::time::*;
use studio_core::Result;

/// Playback needs media + render together: core can't call them, so the app does.
struct AppSession {
    media: Arc<studio_media::Media>,
    compositor: studio_render::Compositor,
}

impl SessionHost for AppSession {
    fn start_playback(&self, clips: Vec<MediaRef>, _rate: EditRate, from: Rational) -> Result<FrameStreamId> {
        let mut tracks = vec![];
        for c in &clips {
            let mut r = self.media.open(c, FrameRequest { format: PixelFormat::Nv12, max_size: None })?;
            r.seek(from)?;
            tracks.push(r);
        }
        self.compositor.play(tracks, 3)
    }
}

fn plugin_package(strength_default: f64) -> Vec<u8> {
    serde_json::json!({
        "manifest": {
            "id": "acme.look",
            "wit": "studio:plugin@0.1.0",
            "nodes": [
                { "name": "vignette", "kind": "shader", "params": { "strength": strength_default }, "wgsl": "vignette.wgsl" },
                { "name": "invert", "kind": "wasm", "params": {}, "memory_mib": 256 }
            ]
        },
        "component": "invert",
        "files": { "vignette.wgsl": "@group(0) @binding(0) var src: texture_2d<f32>; @compute @workgroup_size(8,8) fn main() {}" }
    })
    .to_string()
    .into_bytes()
}

fn step(title: &str) {
    println!("\n━━ {title}");
}

fn main() {
    // ───────── composition: engines behind core traits ─────────
    step("0. Compose: studio-app injects engine impls into core traits");
    let blobs: Arc<dyn BlobStore> = Arc::new(MemBlobStore::default());
    let media = Arc::new(studio_media::Media { blobs: blobs.clone() });
    let device = studio_render::RenderDevice::new();
    let textures = Arc::new(studio_render::TextureRegistry::default());
    let fal = Arc::new(studio_ml::FalProvider::new());
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(studio_ml::LocalProvider::new()));
    providers.register(fal.clone());
    let services = Arc::new(Services {
        blobs: blobs.clone(),
        media_reader: media.clone(),
        media_writer: media.clone(),
        stagers: vec![Arc::new(studio_render::RenderStager(device.clone()))],
        providers: Arc::new(providers),
        previews: Arc::new(studio_render::RenderPreviews { device: device.clone(), textures: textures.clone() }),
    });

    let mut registry = NodeRegistry::default();
    for (d, e) in core_node_types()
        .into_iter()
        .chain(studio_vfx::node_types())
        .chain(studio_editing::node_types())
        .chain(studio_3d::node_types())
        .chain(studio_audio::node_types())
        .chain(studio_biz::node_types())
    {
        registry.register(d, e);
    }
    // Plugins: studio-wasm loads; the app binds Shader Nodes to studio-render.
    let pkg = plugin_package(0.5);
    let plugin = studio_wasm::load(&pkg).expect("plugin loads");
    for (d, e) in plugin.wasm_nodes {
        registry.register(d, e);
    }
    for s in plugin.shader_nodes {
        studio_render::validate_wgsl(&s.wgsl).expect("naga ok");
        let exec = studio_render::ShaderNodeExecutor { device: device.clone(), wgsl: s.wgsl, param_names: s.param_names };
        registry.register(s.descriptor, Arc::new(exec));
    }
    println!("registered node types: {:?}", registry.ids().collect::<Vec<_>>());
    println!("plugin {} pinned by package hash {:?}", plugin.id, plugin.package);
    let registry = Arc::new(registry);

    let session = Arc::new(AppSession {
        media: media.clone(),
        compositor: studio_render::Compositor { device: device.clone(), textures: textures.clone() },
    });
    let policy = RoutingPolicy { allow_cloud: true, preset: Preset::Balanced, budget_usd: 2.0 };
    let (client, events, engine_thread) = {
        let (r, s, sess) = (registry.clone(), services.clone(), session.clone());
        spawn_engine(move |sink| Engine::new(policy, r, s, sink, sess))
    };
    let mut ui = studio_ui::Workspace { client, events, textures: textures.clone(), revision: Revision(0) };
    let pump = |ui: &mut studio_ui::Workspace| {
        for l in ui.pump() {
            println!("{l}");
        }
    };
    let billed = || fal.billed.load(Ordering::Relaxed);
    let shot = ShotId::from("s01_010");

    // ───────── authoring ─────────
    step("1. UI drafts a Shot via studio-agent (non-mutating), applies it as commands");
    ui.draft_and_apply(&shot.0, "A lighthouse keeper climbs the stairs at dusk").unwrap();
    ui.send(Command::PinPlugin { shot: shot.clone(), plugin: plugin.id.clone(), package: plugin.package }).unwrap();
    let add = |id: &str, ty: &str, output: bool| Command::AddNode {
        shot: shot.clone(),
        node: GraphNode { id: id.into(), node_type: ty.into(), params: Default::default(), seed: 7, output, pin_endpoint: None },
    };
    let connect = |a: &str, ap: &str, b: &str, bp: &str| Command::Connect {
        shot: shot.clone(),
        edge: Edge { from: PortRef { node: a.into(), port: ap.into() }, to: PortRef { node: b.into(), port: bp.into() } },
    };
    ui.send(add("look", "plugin:acme.look/vignette", false)).unwrap();
    ui.send(add("grade", "plugin:acme.look/invert", true)).unwrap();
    ui.send(connect("gen", "video", "look", "in")).unwrap();
    ui.send(connect("look", "out", "grade", "in")).unwrap();
    ui.send(Command::SetParam { shot: shot.clone(), node: "look".into(), name: "strength".into(), value: ParamValue::Float(0.5) }).unwrap();
    pump(&mut ui);

    step("2. Compile: Routing pins Endpoints into the DAG; keys are content hashes");
    ui.send(Command::Compile { shot: shot.clone() }).unwrap();
    pump(&mut ui);

    step("3. Run: Job to fal (poll, ingest), local depth reads Frames via core MediaReader, Shader Node on render, Wasm Node region-copies");
    ui.send(Command::Run { shot: shot.clone(), targets: None }).unwrap();
    pump(&mut ui);
    for l in fal.log.lock().unwrap().iter() {
        println!("  fal adapter: {l}");
    }
    println!("  fal Jobs billed so far: {}", billed());

    step("4. Run again unchanged: every Node is a cache hit, nothing re-billed");
    ui.send(Command::Run { shot: shot.clone(), targets: None }).unwrap();
    pump(&mut ui);
    println!("  fal Jobs billed so far: {}", billed());

    step("5. Edit the Shader Node param: only it and its descendants re-execute");
    ui.send(Command::SetParam { shot: shot.clone(), node: "look".into(), name: "strength".into(), value: ParamValue::Float(0.8) }).unwrap();
    ui.send(Command::Run { shot: shot.clone(), targets: None }).unwrap();
    pump(&mut ui);

    step("6. Undo: the earlier keys hit the cache again");
    ui.send(Command::Undo).unwrap();
    ui.send(Command::Run { shot: shot.clone(), targets: None }).unwrap();
    pump(&mut ui);

    step("7. Restart (session cache dropped): Expensive outputs come from disk, Cheap ones recompute");
    ui.send(Command::DropSessionCache).unwrap();
    ui.send(Command::Run { shot: shot.clone(), targets: None }).unwrap();
    pump(&mut ui);
    println!("  fal Jobs billed so far: {}", billed());

    step("8. Partial Run of just the depth pass: no Take (Output Node not completed)");
    ui.send(Command::Reroll { shot: shot.clone(), node: "gen".into() }).unwrap();
    ui.send(Command::Run { shot: shot.clone(), targets: Some(vec!["depth".into()]) }).unwrap();
    pump(&mut ui);
    println!("  fal Jobs billed so far: {} (explicit re-roll = new seed = new paid result)", billed());

    step("9. Routing Policy local-only: text-to-video has no local Endpoint, compile fails");
    ui.send(Command::SetPolicy { policy: RoutingPolicy { allow_cloud: false, preset: Preset::Local, budget_usd: 0.0 } }).unwrap();
    ui.send(Command::Compile { shot: shot.clone() }).unwrap();
    ui.send(Command::SetPolicy { policy: RoutingPolicy { allow_cloud: true, preset: Preset::Quality, budget_usd: 2.0 } }).unwrap();
    ui.send(Command::Compile { shot: shot.clone() }).unwrap();
    pump(&mut ui);

    step("10. Plugin pinned to another package hash: its Nodes fail to compile");
    let other = studio_wasm::load(&plugin_package(0.9)).unwrap().package;
    ui.send(Command::PinPlugin { shot: shot.clone(), plugin: plugin.id.clone(), package: other }).unwrap();
    ui.send(Command::Compile { shot: shot.clone() }).unwrap();
    ui.send(Command::Undo).unwrap();
    pump(&mut ui);

    step("11. Timeline playback: real-time session, not a Run (media decodes NV12 -> render composites)");
    ui.send(Command::PlaceClip { shot: shot.clone() }).unwrap();
    ui.send(Command::StartPlayback { from: Rational::ZERO }).unwrap();
    pump(&mut ui);

    step("12. Wire form: the same enums as JSON-RPC 2.0 over WebSocket");
    let cmd = Command::SetParam { shot: shot.clone(), node: "look".into(), name: "strength".into(), value: ParamValue::Float(0.8) };
    println!("  → {}", serde_json::json!({"jsonrpc":"2.0","id":7,"method":"command","params": Request { expect_revision: Some(Revision(12)), command: cmd }}));
    let ev = Event::Preview { node: "look".into(), stream: FrameStreamId(1), pts: Rational::new(1, 24) };
    println!("  ← {}", serde_json::json!({"jsonrpc":"2.0","method":"event","params": ev}));

    drop(ui);
    let engine = engine_thread.join().unwrap();
    step("13. Persisted Shot document (.studio SQLite row, one JSON per Shot's Node Graph)");
    println!("{}", serde_json::to_string_pretty(&engine.project.shots[&shot].graph).unwrap());
    step("14. Project state");
    let s = &engine.project.shots[&shot];
    println!("  revision {:?}; Takes {:?}; selected {:?}", engine.project.revision, s.takes.iter().map(|t| (t.id, t.assets.clone())).collect::<Vec<_>>(), s.selected);
    for a in engine.project.assets.values() {
        println!("  Asset {:?} {:<18} {:?}", a.id, a.name, a.media.blob);
    }
}
