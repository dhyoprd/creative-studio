//! A missing or wrong ONNX Runtime is a typed error, never a crash (#106).
//!
//! These tests never load the real library: one that loads stays for the life
//! of the process, so what works is tested in `onnx_runtime.rs`.

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use studio_ml::onnx_runtime::{OnnxRuntime, OnnxRuntimeError};

fn library_in(dir: &Path) -> PathBuf {
    dir.join(format!("{DLL_PREFIX}onnxruntime{DLL_SUFFIX}"))
}

/// Compiles `source` as the library that [`OnnxRuntime::load`] would load from `dir`.
fn compile_library(source: &str, dir: &Path) {
    let source_file = dir.join("library.rs");
    fs::write(&source_file, source).unwrap();
    let output = Command::new("rustc")
        .args(["--edition=2024", "--crate-type=cdylib", "-o"])
        .arg(library_in(dir))
        .arg(&source_file)
        .output()
        .expect("rustc runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_missing_library_is_named_in_the_error() {
    let dir = tempfile::tempdir().unwrap();

    let error = OnnxRuntime::load(dir.path()).unwrap_err();

    assert!(
        matches!(&error, OnnxRuntimeError::Missing { library } if *library == library_in(dir.path())),
        "{error:?}"
    );
}

#[test]
fn a_file_that_is_no_library_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(library_in(dir.path()), "not a library").unwrap();

    let error = OnnxRuntime::load(dir.path()).unwrap_err();

    assert!(
        matches!(&error, OnnxRuntimeError::Unloadable { library, .. } if *library == library_in(dir.path())),
        "{error:?}"
    );
}

#[test]
fn a_library_that_is_not_onnx_runtime_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    compile_library(
        r#"#[unsafe(no_mangle)] pub extern "C" fn something_else() {}"#,
        dir.path(),
    );

    let error = OnnxRuntime::load(dir.path()).unwrap_err();

    assert!(
        matches!(&error, OnnxRuntimeError::NotOnnxRuntime { library } if *library == library_in(dir.path())),
        "{error:?}"
    );
}

/// Linux distributions and Windows itself carry older ONNX Runtimes.
#[test]
fn an_onnx_runtime_older_than_ort_needs_is_refused_with_its_version() {
    let dir = tempfile::tempdir().unwrap();
    // `OrtApiBase` from onnxruntime_c_api.h: GetApi, then GetVersionString.
    compile_library(
        r#"
        use std::ffi::{c_char, c_void};
        #[repr(C)]
        pub struct OrtApiBase {
            get_api: extern "system" fn(u32) -> *const c_void,
            get_version_string: extern "system" fn() -> *const c_char,
        }
        extern "system" fn get_api(_version: u32) -> *const c_void { std::ptr::null() }
        extern "system" fn get_version_string() -> *const c_char { c"1.20.1".as_ptr() }
        static BASE: OrtApiBase = OrtApiBase { get_api, get_version_string };
        #[unsafe(no_mangle)]
        pub extern "system" fn OrtGetApiBase() -> *const OrtApiBase { &BASE }
        "#,
        dir.path(),
    );

    let error = OnnxRuntime::load(dir.path()).unwrap_err();

    assert!(
        matches!(&error, OnnxRuntimeError::WrongVersion { found, .. } if found == "1.20.1"),
        "{error:?}"
    );
}

/// ADR-0035 allows no telemetry, and Microsoft's builds start theirs as they
/// load. The variable must be absent from the start of a process, so this test
/// runs itself again in one without it.
#[test]
fn nothing_loads_while_telemetry_is_on() {
    const CHILD: &str = "STUDIO_ML_TELEMETRY_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        for value in [None, Some("0")] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "nothing_loads_while_telemetry_is_on"])
                .env(CHILD, "1")
                .env_remove("ORT_DISABLE_TELEMETRY");
            if let Some(value) = value {
                child.env("ORT_DISABLE_TELEMETRY", value);
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "with {value:?}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
        return;
    }

    // Refused before it looks for the library, which is missing here.
    let dir = tempfile::tempdir().unwrap();
    let error = OnnxRuntime::load(dir.path()).unwrap_err();
    assert!(matches!(error, OnnxRuntimeError::TelemetryOn), "{error:?}");
}
