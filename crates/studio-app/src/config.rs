//! What the binary is asked to do, from its flags, and the per-user places
//! it keeps things by default.

use std::ffi::OsString;
use std::path::PathBuf;

/// What the composition root is configured with, from flags or by a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    /// The per-user Node output cache directory.
    pub cache_dir: PathBuf,
}

/// How the headless JSON-RPC server is set up. It always binds `127.0.0.1`:
/// M1 has no flag that exposes it to the network (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// The loopback port to listen on; 0 picks a free one.
    pub port: u16,
    /// The user-only file that holds the bearer token, made on first start.
    pub token_file: PathBuf,
}

/// The port a headless engine listens on unless `--port` says otherwise.
pub const DEFAULT_PORT: u16 = 47810;

/// One run of `studio-app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub app: AppConfig,
    pub server: ServerConfig,
}

impl Launch {
    /// Reads `--headless [--port <n>] [--token-file <path>] [--cache-dir <path>]`.
    /// `--headless` is required until the desktop app exists (M2).
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
        let mut headless = false;
        let (mut cache_dir, mut token_file, mut port) = (None, None, None);
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = |flag: &str| args.next().ok_or_else(|| format!("{flag} needs a value"));
            match arg.to_str() {
                Some("--headless") => headless = true,
                Some(flag @ "--cache-dir") => cache_dir = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--token-file") => token_file = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--port") => {
                    let raw = value(flag)?;
                    let parsed = raw.to_str().and_then(|raw| raw.parse::<u16>().ok());
                    port = Some(parsed.ok_or_else(|| {
                        format!("--port needs a port number, got {}", raw.to_string_lossy())
                    })?);
                }
                _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
            }
        }
        if !headless {
            return Err("only --headless is available until the desktop app arrives".to_owned());
        }
        let cache_dir = match cache_dir {
            Some(dir) => dir,
            None => user_dir(UserDir::Cache)
                .ok_or("no platform cache directory could be found; pass --cache-dir <path>")?,
        };
        let token_file = match token_file {
            Some(file) => file,
            None => user_dir(UserDir::Config)
                .map(|dir| dir.join("engine.token"))
                .ok_or("no platform config directory could be found; pass --token-file <path>")?,
        };
        Ok(Launch {
            app: AppConfig { cache_dir },
            server: ServerConfig {
                port: port.unwrap_or(DEFAULT_PORT),
                token_file,
            },
        })
    }
}

enum UserDir {
    Cache,
    Config,
}

/// `<platform dir>/creative-studio`, for this user only. On Windows both
/// kinds share Local AppData, so each gets a subfolder.
fn user_dir(kind: UserDir) -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = |sub: &str| env("HOME").map(|home| PathBuf::from(home).join(sub));
    let base = if cfg!(target_os = "windows") {
        // Both live under Local AppData, so each needs its own folder:
        // clearing the cache must not take the token with it.
        let sub = match kind {
            UserDir::Cache => "cache",
            UserDir::Config => "config",
        };
        return env("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("creative-studio").join(sub));
    } else if cfg!(target_os = "macos") {
        match kind {
            UserDir::Cache => home("Library/Caches"),
            UserDir::Config => home("Library/Application Support"),
        }
    } else {
        let (var, fallback) = match kind {
            UserDir::Cache => ("XDG_CACHE_HOME", ".cache"),
            UserDir::Config => ("XDG_CONFIG_HOME", ".config"),
        };
        env(var)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| home(fallback))
    };
    base.map(|dir| dir.join("creative-studio"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Result<Launch, String> {
        Launch::from_args(args.iter().map(OsString::from))
    }

    #[test]
    fn flags_override_the_defaults() {
        let launch = launch(&[
            "--headless",
            "--cache-dir",
            "/tmp/c",
            "--token-file",
            "/tmp/t",
            "--port",
            "0",
        ])
        .unwrap();

        assert_eq!(launch.app.cache_dir, PathBuf::from("/tmp/c"));
        assert_eq!(launch.server.token_file, PathBuf::from("/tmp/t"));
        assert_eq!(launch.server.port, 0);
    }

    #[test]
    fn unknown_incomplete_or_non_headless_launches_are_refused() {
        assert!(launch(&["--headless", "--bogus"]).is_err());
        assert!(launch(&["--headless", "--cache-dir"]).is_err());
        assert!(launch(&["--headless", "--port", "70000"]).is_err());
        assert!(launch(&["--cache-dir", "/tmp/c"]).is_err());
    }
}
