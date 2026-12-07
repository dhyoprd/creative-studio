//! PROTOTYPE studio-ml: every Provider adapter, local and cloud (ADR-0004).
//! Reads media only through core's MediaReader (ADR-0015): no studio-media edge.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use studio_core::camera::{CameraPath, CameraState};
use studio_core::ids::*;
use studio_core::media::*;
use studio_core::provider::*;
use studio_core::registry::Services;
use studio_core::tensor::*;
use studio_core::{err, Result};

// ---------- local Provider (candle stand-in) ----------

pub struct LocalProvider {
    done: Mutex<HashMap<JobId, MediaRef>>,
    next: AtomicU64,
}

impl LocalProvider {
    pub fn new() -> Self {
        LocalProvider { done: Mutex::default(), next: AtomicU64::new(1) }
    }
}

impl Provider for LocalProvider {
    fn id(&self) -> ProviderId {
        "local".into()
    }
    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        vec![EndpointDescriptor {
            id: "local/depth-anything-v2-small".into(),
            provider: "local".into(),
            model: "depth-anything-v2-small".into(),
            model_hash: "sha256:9f1c…(safetensors)".into(),
            capabilities: vec![Capability::DepthEstimation],
            local: true,
            est_cost_usd: 0.0,
            quality: 0.6,
        }]
    }
    fn submit(&self, _ep: &EndpointDescriptor, req: &JobRequest, s: &Services) -> Result<JobId> {
        let JobRequest::DepthEstimation { input } = req else { return err("local: unsupported") };
        // ML asks for RGB; studio-media converts (swscale), core trait in between.
        let mut rd = s.media_reader.open(input, FrameRequest { format: PixelFormat::Rgb8, max_size: Some((518, 518)) })?;
        let mut sink = s.media_writer.create(s.media_reader.probe(input)?)?;
        while let Some(f) = rd.next_frame()? {
            let rgb = f.data.host_bytes().unwrap();
            let depth: Vec<u8> = rgb.chunks(3).map(|p| ((p[0] as u16 + p[1] as u16 + p[2] as u16) / 3) as u8).collect();
            let shape = vec![f.height as usize, f.width as usize];
            sink.write_frame(&Frame { format: PixelFormat::Gray8, data: TensorHandle::host(depth, DType::U8, shape), ..f })?;
        }
        let id = JobId(self.next.fetch_add(1, Ordering::Relaxed));
        self.done.lock().unwrap().insert(id, sink.finish()?);
        Ok(id)
    }
    fn poll(&self, job: JobId, _s: &Services) -> Result<JobStatus> {
        Ok(JobStatus::Succeeded(vec![self.done.lock().unwrap()[&job].clone()]))
    }
}

// ---------- fake cloud Provider (fal-shaped, poll-only) ----------

pub struct FalProvider {
    jobs: Mutex<HashMap<JobId, (u32, JobRequest, EndpointId)>>,
    next: AtomicU64,
    pub billed: AtomicU64,
    pub log: Mutex<Vec<String>>,
}

impl FalProvider {
    pub fn new() -> Self {
        FalProvider { jobs: Mutex::default(), next: AtomicU64::new(1), billed: AtomicU64::new(0), log: Mutex::default() }
    }
}

/// Edge conversion glTF (Y-up, -Z fwd) -> OpenCV (Y-down, +Z fwd) intrinsics (ADR-0010).
pub fn to_opencv(s: &CameraState, w: u32) -> ([f32; 3], f32) {
    let p = s.position;
    let fx = s.focal_mm / s.sensor_mm[0] * w as f32;
    ([p[0], -p[1], -p[2]], fx)
}

fn camera_payload(ep: &EndpointId, cam: &Option<CameraPath>, log: &Mutex<Vec<String>>) {
    let Some(cam) = cam else { return };
    let s0 = cam.evaluate(cam.keys[0].t);
    if ep.0.contains("wan") {
        log.lock().unwrap().push(format!("{ep}: symbolic-only camera -> derived Camera Move 'dolly in' (fit warning: lens change dropped)"));
    } else {
        let (pos, fx) = to_opencv(&s0, 1280);
        log.lock().unwrap().push(format!("{ep}: OpenCV extrinsics t={pos:?} fx={fx:.0}px"));
    }
}

impl Provider for FalProvider {
    fn id(&self) -> ProviderId {
        "fal".into()
    }
    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        let ep = |id: &str, m: &str, cost, q| EndpointDescriptor {
            id: id.into(),
            provider: "fal".into(),
            model: m.into(),
            model_hash: format!("{m}@2026-11"),
            capabilities: vec![Capability::TextToVideo],
            local: false,
            est_cost_usd: cost,
            quality: q,
        };
        vec![ep("fal/wan-2.2", "wan-2.2", 0.40, 0.70), ep("fal/kling-2.5", "kling-2.5", 1.20, 0.90)]
    }
    fn submit(&self, ep: &EndpointDescriptor, req: &JobRequest, _s: &Services) -> Result<JobId> {
        if let JobRequest::TextToVideo { camera, .. } = req {
            camera_payload(&ep.id, camera, &self.log);
        }
        self.billed.fetch_add(1, Ordering::Relaxed);
        let id = JobId(1000 + self.next.fetch_add(1, Ordering::Relaxed));
        self.jobs.lock().unwrap().insert(id, (0, req.clone(), ep.id.clone()));
        Ok(id)
    }
    fn poll(&self, job: JobId, s: &Services) -> Result<JobStatus> {
        let mut jobs = self.jobs.lock().unwrap();
        let (polls, req, _) = jobs.get_mut(&job).unwrap();
        *polls += 1;
        if *polls < 3 {
            return Ok(JobStatus::Running { progress: *polls as f32 / 3.0 });
        }
        let JobRequest::TextToVideo { seed, .. } = req else { unreachable!() };
        // "Download" the mp4 and ingest byte-exact before anyone sees it (ADR-0005).
        // The adapter only moves bytes; it never decodes them.
        let bytes = cloud_mp4_bytes(8, 4, 6, *seed as u8 | 1);
        Ok(JobStatus::Succeeded(vec![MediaRef { blob: s.blobs.put(bytes), kind: MediaKind::Video, range: None }]))
    }
}

/// Fixture for what the provider's URL serves. (Same fake container as studio-media.)
fn cloud_mp4_bytes(w: u32, h: u32, frames: u32, seed: u8) -> Vec<u8> {
    let mut out = format!("{{\"w\":{w},\"h\":{h},\"rate\":[24,1],\"frames\":{frames},\"kind\":\"Video\"}}\n").into_bytes();
    out.extend((0..w * h * 3 * frames).map(|i| (i as u8).wrapping_mul(seed)));
    out
}
