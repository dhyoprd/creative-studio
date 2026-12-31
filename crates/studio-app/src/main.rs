//! The `studio-app` binary: composes the engine through the library target,
//! then opens the desktop workspace, or with `--headless` serves it over
//! JSON-RPC 2.0 on WebSocket until interrupted. `studio-app models` manages
//! the weights of local Models instead, and composes no engine.

use std::process::ExitCode;
use std::sync::Arc;

use studio_app::headless::Server;
use studio_app::{Launch, Mode, ServerConfig, desktop, models_cli};
use studio_media::{SoundDevice, SystemDevice};
use studio_render::TextureRegistry;

fn main() -> ExitCode {
    disable_telemetry();
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|first| first == "models").is_some() {
        return models_cli::run(args);
    }
    let launch = match Launch::from_args(args) {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("studio-app: {error}");
            return ExitCode::from(2);
        }
    };
    start_logging(&launch.mode);
    log_libav();
    let previews = Arc::new(TextureRegistry::new());
    // Whoever uses a headless engine isn't at this machine to hear it.
    let device = match launch.mode {
        Mode::Desktop => Some(Arc::new(SystemDevice) as Arc<dyn SoundDevice>),
        Mode::Headless(_) => None,
    };
    let engine = match studio_app::compose_with(&launch.app, previews.clone(), device) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!(
                "studio-app: cannot prepare {}: {error}",
                launch.app.cache_dir.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let ran = match &launch.mode {
        Mode::Headless(server) => serve(engine.clone(), server).map_err(|error| error.to_string()),
        Mode::Desktop => desktop::run(engine.clone(), previews).map_err(|error| error.to_string()),
    };
    engine.shutdown();
    match ran {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("studio-app: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Keeps Microsoft's ONNX Runtime, which a local Model may load later, from
/// sending telemetry (ADR-0035). Only its environment can tell it.
#[expect(unsafe_code)]
fn disable_telemetry() {
    // SAFETY: `main` calls this before anything else, so no other thread runs
    // that could read the environment meanwhile.
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
}

/// Serves until Ctrl-C, or SIGTERM on Unix. The first line on stdout is the address, for scripts.
fn serve(engine: studio_core::Engine, config: &ServerConfig) -> std::io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    let _entered = runtime.enter();
    let server = Server::bind(engine, config)?;
    println!("studio-app listening on ws://{}", server.local_addr()?);
    eprintln!(
        "studio-app: clients authenticate with the token in {}",
        config.token_file.display()
    );
    runtime.block_on(async {
        tokio::select! {
            served = server.serve() => served,
            stopped = stop_signal() => stopped,
        }
    })
}

/// Resolves when the process is asked to stop.
async fn stop_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            interrupted = tokio::signal::ctrl_c() => interrupted,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

/// Logs to stderr. eframe says why it gave up only through `log`, so the
/// desktop takes those records too; a headless engine leaves them out.
///
/// Mind what more logging would show: tungstenite logs each frame it receives
/// through `log` at TRACE, and a `set_provider_key` frame holds a key
/// (ADR-0034). Two things keep that out of a headless engine's log: it takes
/// no `log` records, and it stops at INFO, whatever the environment asks for.
/// Before changing either, leave tungstenite's records out.
/// `tests/provider_keys.rs` fails once a key can be logged.
///
/// The desktop's log stops at INFO too, and must: at TRACE egui-winit logs
/// each key pressed, so also those of a Provider Key typed into Settings.
fn start_logging(mode: &Mode) {
    let logs = tracing_subscriber::fmt().with_writer(std::io::stderr);
    match mode {
        Mode::Desktop => logs.init(),
        Mode::Headless(_) => tracing::subscriber::set_global_default(logs.finish())
            .expect("nothing has set a subscriber yet"),
    }
}

/// ADR-0013: log which libav the process loaded and the licence it reports.
/// Users may swap in their own libav, so the licence is never enforced.
fn log_libav() {
    let libav = studio_media::libav::build_info();
    tracing::info!(
        version = libav.version.as_str(),
        license = libav.license.as_str(),
        configuration = libav.configuration.as_str(),
        "libav loaded"
    );
}
