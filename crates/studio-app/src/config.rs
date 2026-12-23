//! What the binary is asked to do, from its flags, and the per-user places
//! it keeps things by default.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use studio_ml::ProvidersConfig;

/// The name of the file consents are kept in, wherever it is.
const CONSENTS_FILE: &str = "consents.json";

/// What the composition root is configured with, from flags or by a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    /// The per-user Node output cache directory.
    pub cache_dir: PathBuf,
    /// The per-user file that remembers which Endpoints may be sent the
    /// user's media.
    pub consents_file: PathBuf,
    /// How `studio-ml`'s Providers are set up.
    pub providers: ProvidersConfig,
}

impl AppConfig {
    /// Caching in `cache_dir`, with every Provider set up by default.
    /// Consents are kept in there too, so a test or demo never touches the
    /// user's own; [`Launch::from_args`] picks where the app keeps them.
    pub fn new(cache_dir: PathBuf) -> AppConfig {
        AppConfig {
            consents_file: cache_dir.join(CONSENTS_FILE),
            cache_dir,
            providers: ProvidersConfig::default(),
        }
    }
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

/// What one run of `studio-app` serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// The desktop workspace, which serves no network API.
    Desktop,
    /// The JSON-RPC server, with no window.
    Headless(ServerConfig),
}

/// One run of `studio-app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub app: AppConfig,
    pub mode: Mode,
}

impl Launch {
    /// Reads `[--headless [--port <n>] [--token-file <path>]] [--cache-dir <path>]
    /// [--consents-file <path>]`, and in a build with the test Provider,
    /// `[--test-provider-latency-ms <n>] [--test-provider-progress-steps <n>]
    /// [--test-provider-cloud]`. Without `--headless` it is the
    /// desktop workspace, which takes no server flags.
    /// Consents are kept beside the token file by default, which is the
    /// user's config directory unless told otherwise.
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
        let mut headless = false;
        let (mut cache_dir, mut token_file, mut port) = (None, None, None);
        let mut consents_file = None;
        let mut providers = ProvidersConfig::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = |flag: &str| args.next().ok_or_else(|| format!("{flag} needs a value"));
            match arg.to_str() {
                Some("--headless") => headless = true,
                Some(flag @ "--cache-dir") => cache_dir = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--consents-file") => {
                    consents_file = Some(PathBuf::from(value(flag)?));
                }
                Some(flag @ "--token-file") => token_file = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--port") => port = Some(number(flag, value(flag)?, "a port number")?),
                Some(flag @ "--test-provider-latency-ms") if studio_ml::HAS_TEST_PROVIDER => {
                    let ms = number(flag, value(flag)?, "a whole number of milliseconds")?;
                    providers.test_provider.latency = Duration::from_millis(ms);
                }
                Some(flag @ "--test-provider-progress-steps") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.progress_steps =
                        number(flag, value(flag)?, "a whole number of steps")?;
                }
                Some("--test-provider-cloud") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.cloud = true;
                }
                Some(
                    "--test-provider-latency-ms"
                    | "--test-provider-progress-steps"
                    | "--test-provider-cloud",
                ) => {
                    return Err(format!(
                        "{} needs a build with the test Provider (--features test-provider)",
                        arg.to_string_lossy()
                    ));
                }
                _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
            }
        }
        if !headless && (port.is_some() || token_file.is_some()) {
            return Err("--port and --token-file need --headless".to_owned());
        }
        let cache_dir = match cache_dir {
            Some(dir) => dir,
            None => user_dir(UserDir::Cache)
                .ok_or("no platform cache directory could be found; pass --cache-dir <path>")?,
        };
        let config_dir = || user_dir(UserDir::Config);
        let consents_file = consents_file
            .or_else(|| {
                let beside_token = token_file
                    .as_ref()
                    .map(|token: &PathBuf| token.with_file_name(CONSENTS_FILE));
                beside_token.or_else(|| Some(config_dir()?.join(CONSENTS_FILE)))
            })
            .ok_or("no platform config directory could be found; pass --consents-file <path>")?;
        let mode = if headless {
            let token_file = match token_file {
                Some(file) => file,
                None => config_dir().map(|dir| dir.join("engine.token")).ok_or(
                    "no platform config directory could be found; pass --token-file <path>",
                )?,
            };
            Mode::Headless(ServerConfig {
                port: port.unwrap_or(DEFAULT_PORT),
                token_file,
            })
        } else {
            Mode::Desktop
        };
        Ok(Launch {
            app: AppConfig {
                cache_dir,
                consents_file,
                providers,
            },
            mode,
        })
    }
}

/// Parses `flag`'s `raw` value as a number, or says it needs `what`.
fn number<T: std::str::FromStr>(flag: &str, raw: OsString, what: &str) -> Result<T, String> {
    raw.to_str()
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| format!("{flag} needs {what}, got {}", raw.to_string_lossy()))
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
            "--consents-file",
            "/tmp/consents",
            "--port",
            "0",
        ])
        .unwrap();

        assert_eq!(launch.app.cache_dir, PathBuf::from("/tmp/c"));
        let server = ServerConfig {
            port: 0,
            token_file: PathBuf::from("/tmp/t"),
        };
        assert_eq!(launch.mode, Mode::Headless(server));
        assert_eq!(launch.app.consents_file, PathBuf::from("/tmp/consents"));
        assert_eq!(launch.app.providers, ProvidersConfig::default());
    }

    #[test]
    fn consents_are_kept_beside_the_token_and_the_same_for_both_modes() {
        let headless = launch(&["--headless", "--cache-dir", "/tmp/c"]).unwrap();
        let desktop = launch(&["--cache-dir", "/tmp/c"]).unwrap();
        let elsewhere = launch(&[
            "--headless",
            "--cache-dir",
            "/tmp/c",
            "--token-file",
            "/tmp/private/engine.token",
        ])
        .unwrap();

        let Mode::Headless(server) = &headless.mode else {
            panic!("expected Headless, got {:?}", headless.mode);
        };
        let beside = |token: &PathBuf| token.with_file_name("consents.json");
        assert_eq!(headless.app.consents_file, beside(&server.token_file));
        assert_eq!(desktop.app.consents_file, headless.app.consents_file);
        assert_eq!(
            elsewhere.app.consents_file,
            PathBuf::from("/tmp/private/consents.json")
        );
    }

    /// This crate's tests build `studio-ml` with the test Provider.
    #[test]
    fn the_test_providers_latency_and_progress_steps_come_from_flags() {
        let launch = launch(&[
            "--headless",
            "--cache-dir",
            "/tmp/c",
            "--test-provider-latency-ms",
            "250",
            "--test-provider-progress-steps",
            "5",
            "--test-provider-cloud",
        ])
        .unwrap();

        let test_provider = launch.app.providers.test_provider;
        assert_eq!(test_provider.latency, Duration::from_millis(250));
        assert_eq!(test_provider.progress_steps, 5);
        assert!(test_provider.cloud);
    }

    #[test]
    fn no_mode_flag_is_the_desktop_workspace() {
        let launch = launch(&["--cache-dir", "/tmp/c"]).unwrap();

        assert_eq!(launch.mode, Mode::Desktop);
        assert_eq!(launch.app.cache_dir, PathBuf::from("/tmp/c"));
    }

    #[test]
    fn unknown_incomplete_or_misplaced_flags_are_refused() {
        assert!(launch(&["--headless", "--bogus"]).is_err());
        assert!(launch(&["--headless", "--cache-dir"]).is_err());
        assert!(launch(&["--headless", "--port", "70000"]).is_err());
        assert!(launch(&["--port", "0"]).is_err());
        assert!(launch(&["--token-file", "/tmp/t"]).is_err());
        assert!(launch(&["--headless", "--test-provider-latency-ms", "-1"]).is_err());
        assert!(launch(&["--headless", "--test-provider-progress-steps", "x"]).is_err());
    }
}
