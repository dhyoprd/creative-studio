//! Composition root: builds Services, registers executors and serves the
//! Command/Event API. Nothing may depend on it (ADR-0003).
//!
//! This library holds all of the composition logic. The `studio-app` binary
//! uses it, and so do this crate's integration tests as the test composition
//! root, so the two can't drift apart. No other crate may depend on it, and
//! the tier gate enforces that.

use std::ffi::OsString;
use std::path::PathBuf;

use studio_core::{Engine, Services};

/// What the composition root is configured with, from flags or by a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    /// The per-user Node output cache directory.
    pub cache_dir: PathBuf,
}

impl AppConfig {
    /// Reads `--cache-dir <path>`, defaulting to the platform cache directory.
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<AppConfig, String> {
        let mut cache_dir = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--cache-dir") => {
                    let path = args.next().ok_or("--cache-dir needs a path")?;
                    cache_dir = Some(PathBuf::from(path));
                }
                _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
            }
        }
        let cache_dir = match cache_dir {
            Some(dir) => dir,
            None => default_cache_dir()
                .ok_or("no platform cache directory could be found; pass --cache-dir <path>")?,
        };
        Ok(AppConfig { cache_dir })
    }
}

/// `<platform cache dir>/creative-studio`, the per-user cache location.
fn default_cache_dir() -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let base = if cfg!(target_os = "windows") {
        env("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    } else {
        env("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join(".cache")))
    };
    base.map(|dir| dir.join("creative-studio"))
}

/// Builds the engine's `Services` from engine implementations of the core traits.
pub fn build_services(config: &AppConfig) -> std::io::Result<Services> {
    std::fs::create_dir_all(&config.cache_dir)?;
    Ok(Services {
        cache_dir: config.cache_dir.clone(),
    })
}

/// The whole composition: `Services`, then the engine that serves the
/// Command/Event API over them.
pub fn compose(config: &AppConfig) -> std::io::Result<Engine> {
    Ok(Engine::new(build_services(config)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_dir_flag_overrides_the_platform_default() {
        let config = AppConfig::from_args(["--cache-dir".into(), "/tmp/c".into()]).unwrap();

        assert_eq!(config.cache_dir, PathBuf::from("/tmp/c"));
    }

    #[test]
    fn unknown_or_incomplete_flags_are_refused() {
        assert!(AppConfig::from_args(["--bogus".into()]).is_err());
        assert!(AppConfig::from_args(["--cache-dir".into()]).is_err());
    }
}
