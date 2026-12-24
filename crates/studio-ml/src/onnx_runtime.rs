//! Loads Microsoft's official ONNX Runtime and opens Models on it
//! ([ADR-0035]). Nothing links the library: `ort` loads it from the folder it
//! is given, so an engine starts without it and only its Models are missing.
//!
//! [ADR-0035]: https://github.com/dhyoprd/creative-studio/blob/main/docs/adr/0035-one-installer-vendor-runtimes-hash-pinned-and-fetched-from-their-publishers.md

use std::env;
use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use ort::LoadDynamicError;
use ort::environment::Environment;
use ort::ep;
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, SessionBuilder};

/// Set to `1`, it keeps ONNX Runtime from starting its telemetry.
const DISABLE_TELEMETRY: &str = "ORT_DISABLE_TELEMETRY";
/// The folder that holds the library, if it is not the program's own.
const LIBRARY_DIR: &str = "ONNXRUNTIME_LIB_DIR";

/// Why ONNX Runtime, or one of its device tiers, can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OnnxRuntimeError {
    /// Microsoft's macOS and Linux builds write a device id and start an
    /// uploader as they start, unless this variable is already set. ADR-0035
    /// allows no telemetry, so nothing loads without it. A program sets it at
    /// the top of `main`, before it starts a thread.
    #[error("ONNX Runtime would send telemetry: set {DISABLE_TELEMETRY}=1 before it loads")]
    TelemetryOn,
    /// The folder doesn't hold the library.
    #[error("ONNX Runtime is missing: there is no {}", library.display())]
    Missing { library: PathBuf },
    /// The OS can't load the file: it is damaged, built for another machine,
    /// or needs a library this machine lacks.
    #[error("cannot load {}: {reason}", library.display())]
    Unloadable { library: PathBuf, reason: String },
    /// It loads, but it is some other library.
    #[error("{} is not ONNX Runtime", library.display())]
    NotOnnxRuntime { library: PathBuf },
    /// It is an ONNX Runtime too old for `ort`.
    #[error("{} is ONNX Runtime {found}, older than the 1.{oldest_minor} this app needs", library.display())]
    WrongVersion {
        library: PathBuf,
        found: String,
        oldest_minor: u32,
    },
    /// A process can hold only one ONNX Runtime, and it has another.
    #[error("ONNX Runtime is already loaded from {}", loaded.display())]
    AlreadyLoaded { loaded: PathBuf },
    /// The library loaded but didn't start.
    #[error("ONNX Runtime did not start: {reason}")]
    NotStarted { reason: String },
    /// This machine, library or build can't run Models on `tier`.
    #[error("cannot run on {tier:?}: {reason}")]
    TierUnavailable { tier: DeviceTier, reason: String },
}

/// What a Model runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceTier {
    /// Every machine.
    Cpu,
    /// Apple silicon. Give every free dimension of the Model a size with
    /// [`SessionBuilder::with_dimension_override`]: CoreML takes only the
    /// parts whose shapes are fixed, and the rest runs on the CPU.
    CoreMl,
    /// An NVIDIA GPU. Needs the `cuda` feature, ONNX Runtime's CUDA provider
    /// library beside the main one, and CUDA 13 with cuDNN 9.
    Cuda,
}

/// The process's ONNX Runtime.
#[derive(Debug)]
pub struct OnnxRuntime {
    environment: Environment,
    library: PathBuf,
}

/// ONNX Runtime allows one environment per process, even after that one is
/// gone, so the first to load is kept for good.
static LOADED: Mutex<Option<&'static OnnxRuntime>> = Mutex::new(None);

impl OnnxRuntime {
    /// Loads ONNX Runtime from the folder `dir`, or gives the one already
    /// loaded from there. A failed load can be tried again.
    pub fn load(dir: &Path) -> Result<&'static Self, OnnxRuntimeError> {
        // An absolute path, or the OS may find another: Windows has its own
        // onnxruntime.dll in System32.
        let library = std::path::absolute(dir)
            .unwrap_or_else(|_| dir.to_owned())
            .join(format!("{DLL_PREFIX}onnxruntime{DLL_SUFFIX}"));

        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(runtime) = *loaded {
            return if runtime.library == library {
                Ok(runtime)
            } else {
                Err(OnnxRuntimeError::AlreadyLoaded {
                    loaded: runtime.library.clone(),
                })
            };
        }
        let runtime = Box::leak(Box::new(Self::start(library)?));
        *loaded = Some(runtime);
        Ok(runtime)
    }

    fn start(library: PathBuf) -> Result<Self, OnnxRuntimeError> {
        if !telemetry_is_disabled() {
            return Err(OnnxRuntimeError::TelemetryOn);
        }
        if !library.is_file() {
            return Err(OnnxRuntimeError::Missing { library });
        }
        let environment = ort::init_from(&library)
            .map_err(|error| load_error(error, &library))?
            .with_name("creative-studio")
            // The Windows build has no uploader and ignores the variable. This
            // turns off the trace events it offers to the OS instead.
            .with_telemetry(false)
            .build()
            .map_err(|error| OnnxRuntimeError::NotStarted {
                reason: error.to_string(),
            })?;
        Ok(Self {
            environment,
            library,
        })
    }

    /// The library it was loaded from.
    pub fn library(&self) -> &Path {
        &self.library
    }

    /// Microsoft's description of the build: its Git commit and flags.
    pub fn build_info(&self) -> &'static str {
        ort::info()
    }

    /// Starts opening a Model on `tier`. It is an error if `tier` can't be
    /// used at all, but operators it doesn't support still run on the CPU.
    pub fn session_builder(&self, tier: DeviceTier) -> Result<SessionBuilder, OnnxRuntimeError> {
        let unavailable = |reason: String| OnnxRuntimeError::TierUnavailable { tier, reason };
        let builder = Session::builder(&self.environment)
            .map_err(|error| unavailable(error.to_string()))?
            // Otherwise `ort` picks a device by itself when none is named, and
            // a Mac runs a CPU session on CoreML, with less exact results.
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|error| unavailable(error.to_string()))?;
        let provider = match tier {
            DeviceTier::Cpu => return Ok(builder),
            // Of CoreML's two formats, the one that gives the CPU's results.
            // With NeuralNetwork, YuNet's outputs were off by up to 0.01.
            DeviceTier::CoreMl => ep::CoreML::default()
                .with_model_format(ep::coreml::ModelFormat::MLProgram)
                .build(),
            #[cfg(feature = "cuda")]
            DeviceTier::Cuda => ep::CUDA::default().build(),
            #[cfg(not(feature = "cuda"))]
            DeviceTier::Cuda => {
                return Err(unavailable("this build has no CUDA support".to_owned()));
            }
        };
        // Without error_on_failure, `ort` logs the failure and uses the CPU.
        builder
            .with_execution_providers([provider.error_on_failure()])
            .map_err(|error| unavailable(error.to_string()))
    }
}

/// The folder this program loads ONNX Runtime from: the one that
/// `ONNXRUNTIME_LIB_DIR` names, as it does in development, or else the folder
/// of the program itself.
pub fn library_dir() -> PathBuf {
    let named = env::var_os(LIBRARY_DIR).filter(|dir| !dir.is_empty());
    let own = || env::current_exe().ok()?.parent().map(Path::to_owned);
    named.map(PathBuf::from).or_else(own).unwrap_or_default()
}

/// Whether the environment turns telemetry off, by ONNX Runtime's own rule.
fn telemetry_is_disabled() -> bool {
    env::var(DISABLE_TELEMETRY).is_ok_and(|value| {
        let value = value.trim().to_ascii_lowercase();
        matches!(value.as_str(), "1" | "true" | "yes" | "on" | "y")
    })
}

fn load_error(error: LoadDynamicError, library: &Path) -> OnnxRuntimeError {
    let library = library.to_owned();
    match error {
        LoadDynamicError::Dlopen { error, .. } => OnnxRuntimeError::Unloadable {
            library,
            reason: error.to_string(),
        },
        LoadDynamicError::MissingApi { .. } | LoadDynamicError::InvalidVersionString => {
            OnnxRuntimeError::NotOnnxRuntime { library }
        }
        LoadDynamicError::BadVersion { version_str, .. } => OnnxRuntimeError::WrongVersion {
            library,
            found: version_str,
            oldest_minor: ort::MINOR_VERSION,
        },
    }
}
