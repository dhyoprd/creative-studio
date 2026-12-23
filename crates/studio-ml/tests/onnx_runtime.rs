//! Microsoft's ONNX Runtime 1.32 loads through `ort` and runs a real Model,
//! YuNet, with the same results on every OS (#106, ADR-0035).
//!
//! Needs `third_party/onnxruntime/fetch.sh` run once, and no network or GPU.

use studio_ml::onnx_runtime::{DeviceTier, OnnxRuntime, OnnxRuntimeError};

#[path = "common/yunet.rs"]
mod yunet;

fn runtime() -> &'static OnnxRuntime {
    OnnxRuntime::load(&yunet::library_dir())
        .unwrap_or_else(|e| panic!("{e}. Run third_party/onnxruntime/fetch.sh"))
}

/// What OpenCV 5.1's own `FaceDetectorYN` finds in the same photo with the
/// same weights: an implementation that shares no code with this one.
const OPENCV: yunet::Face = yunet::Face {
    score: 0.924_926_9,
    bounds: [94.571_44, 83.912_74, 56.904_907, 75.034_87],
    landmarks: [
        113.725_41,
        110.935_196,
        138.937_16,
        110.486_48,
        128.923_93,
        126.296_43,
        115.097_046,
        139.220_29,
        137.825_8,
        138.562_36,
    ],
};

#[track_caller]
fn assert_matches_opencv(face: &yunet::Face) {
    assert!(
        (face.score - OPENCV.score).abs() < 1e-5,
        "{face:?} against {OPENCV:?}"
    );
    let found = face.bounds.iter().chain(&face.landmarks);
    let expected = OPENCV.bounds.iter().chain(&OPENCV.landmarks);
    for (found, expected) in found.zip(expected) {
        // A thousandth of a pixel.
        assert!(
            (found - expected).abs() < 1e-3,
            "{face:?} against {OPENCV:?}"
        );
    }
}

#[test]
fn yunet_on_the_cpu_finds_the_face_opencv_finds() {
    let builder = runtime().session_builder(DeviceTier::Cpu).unwrap();

    let face = yunet::detect(&mut yunet::open(builder).unwrap()).unwrap();

    assert_matches_opencv(&face);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn yunet_runs_wholly_on_coreml_and_finds_the_same_face() {
    // Opening fails if CoreML leaves even one operator to the CPU.
    let builder = runtime()
        .session_builder(DeviceTier::CoreMl)
        .unwrap()
        .with_config_entry("session.disable_cpu_ep_fallback", "1")
        .unwrap();

    let face = yunet::detect(&mut yunet::open(builder).unwrap()).unwrap();

    assert_matches_opencv(&face);
}

#[test]
fn a_tier_the_machine_cannot_have_is_an_error_and_not_the_cpu() {
    let tier = if cfg!(target_os = "macos") {
        DeviceTier::Cuda
    } else {
        DeviceTier::CoreMl
    };

    let error = runtime()
        .session_builder(tier)
        .err()
        .expect("it is refused");

    assert!(
        matches!(&error, OnnxRuntimeError::TierUnavailable { tier: t, .. } if *t == tier),
        "{error:?}"
    );
}

#[test]
fn a_process_keeps_the_first_onnx_runtime_it_loads() {
    let first = runtime();
    assert!(std::ptr::eq(first, runtime()));

    let elsewhere = tempfile::tempdir().unwrap();
    let error = OnnxRuntime::load(elsewhere.path()).unwrap_err();

    assert_eq!(
        error,
        OnnxRuntimeError::AlreadyLoaded {
            loaded: first.library().to_owned()
        }
    );
}
