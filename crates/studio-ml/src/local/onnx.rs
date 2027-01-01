//! Models in ONNX files, which run on Microsoft's ONNX Runtime (ADR-0035).
//! It is loaded by the first Job that needs it.
//!
//! They run on the CPU, on Macs as well. CoreML gives YuNet and SFace the same
//! results, to within 0.000002 of what the Model says. But it takes a second
//! or more to start, and then saves YuNet 6 ms a Frame and makes SFace slower
//! (measured on an M-series Mac, 2026-12-24).

use std::path::Path;

use ort::session::{Session, SessionOutputs};
use studio_core::{FailureKind, JobFailure};

use super::NoResult;
use super::graph::{Chance, Graph};
use crate::onnx_runtime::{DeviceTier, OnnxRuntime, OnnxRuntimeError, library_dir};
use crate::weights::{Lease, onnx};

/// The setting by which ONNX Runtime looks for the tensors of a graph that it
/// got as bytes:
/// <https://github.com/microsoft/onnxruntime/blob/v1.32.0/include/onnxruntime/core/session/onnxruntime_session_options_config_keys.h>.
const TENSORS_IN: &str = "session.model_external_initializers_file_folder_path";

/// Opens the Model in the weight file called `name`.
pub(super) fn open(weights: &Lease, name: &str) -> Result<Session, NoResult> {
    let runtime = OnnxRuntime::load(&library_dir())?;
    let mut builder = runtime.session_builder(DeviceTier::Cpu)?;
    Ok(builder.commit_from_file(weights.path(name))?)
}

/// Opens the network on `tier` whose graph is the weight file called `name`,
/// which keeps its tensors in the file beside it. If it is to have `no_chance`, what it would
/// draw by itself is an input instead, each as it is listed.
pub(super) fn open_graph(
    weights: &Lease,
    name: &str,
    tier: DeviceTier,
    no_chance: bool,
) -> Result<(Session, Vec<Chance>), NoResult> {
    let unreadable = |error: std::io::Error| {
        JobFailure::other(format!("the weight file {name} can't be read: {error}"))
    };
    let graph = std::fs::read(weights.path(name)).map_err(unreadable)?;
    // The store calls it by its hash, and the graph by the name its publisher
    // gave it.
    let tensors = weights.path(&onnx::data_of(name));
    let file = tensors.file_name().and_then(|file| file.to_str());
    let folder = tensors.parent().and_then(Path::to_str);
    let (Some(file), Some(folder)) = (file, folder) else {
        let reason = "ONNX Runtime can't be told the folder of the weights, as it isn't Unicode";
        return Err(JobFailure::other(reason).into());
    };
    let graph = Graph::new(graph).with_tensors_in(file)?;
    let (graph, chances) = match no_chance {
        true => graph.without_chance()?,
        false => (graph, Vec::new()),
    };
    let runtime = OnnxRuntime::load(&library_dir())?;
    let mut builder = runtime.session_builder(tier)?;
    builder = (builder.with_config_entry(TENSORS_IN, folder)).map_err(ort::Error::<()>::from)?;
    Ok((builder.commit_from_memory(graph.bytes())?, chances))
}

/// The `count` numbers a Model gave as its output `name`.
pub(super) fn numbers<'o>(
    outputs: &'o SessionOutputs<'_>,
    name: &str,
    count: usize,
) -> Result<&'o [f32], NoResult> {
    let output = outputs
        .get(name)
        .ok_or_else(|| JobFailure::other(format!("the Model has no output {name:?}")))?;
    let (_, numbers) = output.try_extract_tensor::<f32>()?;
    if numbers.len() != count {
        let found = numbers.len();
        let reason = format!("the Model gave {found} numbers as {name:?} instead of {count}");
        return Err(JobFailure::other(reason).into());
    }
    Ok(numbers)
}

impl From<OnnxRuntimeError> for NoResult {
    fn from(error: OnnxRuntimeError) -> NoResult {
        JobFailure::other(format!("the Model could not run: {error}")).into()
    }
}

impl From<ort::Error> for NoResult {
    fn from(error: ort::Error) -> NoResult {
        let said = error.to_string();
        let reason = format!("the Model could not run: {said}");
        match is_out_of_memory(&said) {
            true => JobFailure::new(FailureKind::OutOfMemory, reason).into(),
            false => JobFailure::other(reason).into(),
        }
    }
}

/// Whether what ONNX Runtime `said` is that a device has no memory left, in the
/// words of its allocator:
/// <https://github.com/microsoft/onnxruntime/blob/v1.32.0/onnxruntime/core/framework/bfc_arena.cc>.
fn is_out_of_memory(said: &str) -> bool {
    [
        "Failed to allocate memory for requested buffer",
        "is smaller than requested bytes",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_device_is_told_from_any_other_error() {
        for (said, full) in [
            (
                "Non-zero status code returned while running MatMul node. BFCArena::\
                 AllocateRawInternal Failed to allocate memory for requested buffer of size 4096",
                true,
            ),
            (
                "Available memory of 1024 is smaller than requested bytes of 4096",
                true,
            ),
            (
                "Invalid rank for input: input_ids Got: 1 Expected: 2",
                false,
            ),
        ] {
            assert_eq!(is_out_of_memory(said), full, "{said}");
        }
    }
}
