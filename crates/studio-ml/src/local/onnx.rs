//! Models in ONNX files, which run on Microsoft's ONNX Runtime (ADR-0035).
//! It is loaded by the first Job that needs it.
//!
//! They run on the CPU, on Macs as well. CoreML gives YuNet and SFace the same
//! results, to within 0.000002 of what the Model says. But it takes a second
//! or more to start, and then saves YuNet 6 ms a Frame and makes SFace slower
//! (measured on an M-series Mac, 2026-12-24).

use ort::session::{Session, SessionOutputs};
use studio_core::JobFailure;

use super::NoResult;
use crate::onnx_runtime::{DeviceTier, OnnxRuntime, OnnxRuntimeError, library_dir};
use crate::weights::Lease;

/// Opens the Model in the weight file called `name`.
pub(super) fn open(weights: &Lease, name: &str) -> Result<Session, NoResult> {
    let runtime = OnnxRuntime::load(&library_dir())?;
    let mut builder = runtime.session_builder(DeviceTier::Cpu)?;
    Ok(builder.commit_from_file(weights.path(name))?)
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
        JobFailure::other(format!("the Model could not run: {error}")).into()
    }
}
