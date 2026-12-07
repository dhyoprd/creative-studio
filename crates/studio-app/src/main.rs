//! The `studio-app` binary: composes the engine through the library target.
//! It serves nothing yet; the headless JSON-RPC server comes next.

use std::process::ExitCode;

fn main() -> ExitCode {
    let config = match studio_app::AppConfig::from_args(std::env::args_os().skip(1)) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("studio-app: {error}");
            return ExitCode::from(2);
        }
    };
    match studio_app::compose(&config) {
        Ok(engine) => {
            engine.shutdown();
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "studio-app: cannot prepare {}: {error}",
                config.cache_dir.display()
            );
            ExitCode::FAILURE
        }
    }
}
