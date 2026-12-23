//! Finds the face in the test photo with YuNet, on the CPU or on a GPU:
//!
//! ```sh
//! third_party/onnxruntime/fetch.sh          # add --cuda for the CUDA tier
//! cargo run -p studio-ml --example yunet -- cpu
//! cargo run -p studio-ml --example yunet -- coreml
//! cargo run -p studio-ml --features cuda --example yunet -- cuda
//! ```
//!
//! It fails if any part of the Model would run on another tier, so it is the
//! check to run by hand on a machine with an NVIDIA GPU (#106).

use std::error::Error;

use studio_ml::onnx_runtime::{DeviceTier, OnnxRuntime};

#[path = "../tests/common/yunet.rs"]
mod yunet;

fn main() -> Result<(), Box<dyn Error>> {
    let tier = match std::env::args().nth(1).as_deref() {
        None | Some("cpu") => DeviceTier::Cpu,
        Some("coreml") => DeviceTier::CoreMl,
        Some("cuda") => DeviceTier::Cuda,
        Some(other) => return Err(format!("not a device tier: {other}").into()),
    };
    let runtime = OnnxRuntime::load(&yunet::library_dir())?;
    println!("library: {}", runtime.library().display());
    println!("build: {}", runtime.build_info());

    let mut builder = runtime.session_builder(tier)?;
    if tier != DeviceTier::Cpu {
        builder = builder.with_config_entry("session.disable_cpu_ep_fallback", "1")?;
    }
    let face = yunet::detect(&mut yunet::open(builder)?)?;
    println!("tier: {tier:?}");
    println!("score: {}", face.score);
    println!("bounds: {:?}", face.bounds);
    println!("landmarks: {:?}", face.landmarks);
    Ok(())
}
