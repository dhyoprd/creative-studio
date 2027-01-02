//! What the binary is asked to do, from its flags, and the per-user places
//! it keeps things by default.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use studio_ml::ProvidersConfig;
use studio_ml::weights::StoreConfig;

/// What the composition root is configured with, from flags or by a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    /// The per-user Node output cache directory.
    pub cache_dir: PathBuf,
    /// Where the weights of local Models are kept, for every project of this
    /// user. Unlike the cache, nothing evicts them.
    pub models: StoreConfig,
    /// Where the user's Provider Keys are kept.
    pub keys: KeyStorage,
    /// The per-user file that remembers which Endpoints may be sent the
    /// user's media.
    pub consents_file: PathBuf,
    /// The per-user file that remembers how many Jobs each Provider runs at
    /// once.
    pub job_limits_file: PathBuf,
    /// How `studio-ml`'s Providers are set up.
    pub providers: ProvidersConfig,
    /// Whether local Models may use the CPU only, whatever else there is.
    pub cpu_only: bool,
}

impl AppConfig {
    /// Caching in `cache_dir`, with every Provider set up by default. Keys
    /// are kept in memory, and weights, consents and Job limits beside the
    /// cache, so a test or demo never touches the user's own;
    /// [`Launch::from_args`] picks where the app keeps them. Models use the
    /// CPU only, so that what is routed where doesn't depend on the machine.
    pub fn new(cache_dir: PathBuf) -> AppConfig {
        AppConfig {
            models: StoreConfig {
                dir: cache_dir.with_file_name("models"),
                licences_file: cache_dir.with_file_name(LICENCES_FILE),
                jobs_download: true,
            },
            consents_file: cache_dir.with_file_name(CONSENTS_FILE),
            job_limits_file: cache_dir.with_file_name(JOB_LIMITS_FILE),
            cache_dir,
            keys: KeyStorage::Memory,
            providers: ProvidersConfig::default(),
            cpu_only: true,
        }
    }
}

/// Where the user's Provider Keys are kept (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStorage {
    /// The operating system's credential store: the desktop's.
    CredentialStore,
    /// Each Provider's environment variable, then this user-only file: a
    /// headless engine's.
    EnvironmentThenFile(PathBuf),
    /// Memory, for as long as the engine runs: a test's or demo's.
    Memory,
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

/// The name of the file that remembers which licences the user accepted.
const LICENCES_FILE: &str = "accepted-licences.json";

/// The name of the file that remembers which Endpoints may be sent the user's
/// media.
const CONSENTS_FILE: &str = "consents.json";

/// The name of the file that remembers how many Jobs each Provider runs at
/// once.
const JOB_LIMITS_FILE: &str = "job-limits.json";

/// The name of the file in the cache folder that has what fal last said its
/// Models cost.
const FAL_TERMS_FILE: &str = "fal-terms.json";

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
    /// Reads `[--headless [--port <n>] [--token-file <path>]
    /// [--keys-file <path>] [--allow-model-downloads]] [--cache-dir <path>]
    /// [--models-dir <path>] [--licenses-file <path>] [--consents-file <path>]
    /// [--job-limits-file <path>] [--no-price-refresh] [--cpu-only]`, and in a
    /// build with the test Provider, `[--test-provider-latency-ms <n>]
    /// [--test-provider-progress-steps <n>] [--test-loopback-port <n>]
    /// [--test-provider-cloud] [--test-provider-metered]
    /// [--test-provider-other-model] [--test-provider-steered]
    /// [--test-provider-faces] [--test-provider-sounds]
    /// [--test-provider-3d] [--test-provider-accounts] [--test-z-image]`,
    /// `--test-loopback-port` to send what is for a cloud Provider to this
    /// machine, and `--test-z-image` to make pictures with fixture weights too. A
    /// headless engine downloads weights for a Job only with
    /// `--allow-model-downloads`. With `--no-price-refresh`, cloud
    /// Providers aren't asked what they charge now, and the prices last known
    /// are gone by. `--cpu-only` rules out the local Models that need a GPU.
    /// Without `--headless` it is the desktop workspace, which takes no server
    /// flags. The keys file is kept beside the token file by default.
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
        let mut headless = false;
        let (mut cache_dir, mut port) = (None, None);
        let (mut token_file, mut keys_file) = (None, None);
        let (mut models_dir, mut licences_file) = (None, None);
        let (mut consents_file, mut job_limits_file) = (None, None);
        let mut allow_model_downloads = false;
        let mut refresh_prices = true;
        let mut cpu_only = false;
        let mut providers = ProvidersConfig::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let mut value = |flag: &str| args.next().ok_or_else(|| format!("{flag} needs a value"));
            match arg.to_str() {
                Some("--headless") => headless = true,
                Some("--allow-model-downloads") => allow_model_downloads = true,
                Some("--no-price-refresh") => refresh_prices = false,
                Some("--cpu-only") => cpu_only = true,
                Some(flag @ "--cache-dir") => cache_dir = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--consents-file") => {
                    consents_file = Some(PathBuf::from(value(flag)?));
                }
                Some(flag @ "--job-limits-file") => {
                    job_limits_file = Some(PathBuf::from(value(flag)?));
                }
                Some(flag @ "--models-dir") => models_dir = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--licenses-file") => {
                    licences_file = Some(PathBuf::from(value(flag)?));
                }
                Some(flag @ "--token-file") => token_file = Some(PathBuf::from(value(flag)?)),
                Some(flag @ "--keys-file") => keys_file = Some(PathBuf::from(value(flag)?)),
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
                Some("--test-provider-metered") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.metered = true;
                }
                Some("--test-provider-other-model") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.other_model = true;
                }
                Some("--test-provider-steered") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.steered = true;
                }
                Some("--test-provider-faces") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.faces = true;
                }
                Some("--test-provider-sounds") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.sounds = true;
                }
                Some("--test-provider-3d") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.three_d = true;
                }
                Some("--test-provider-accounts") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_provider.accounts = true;
                }
                Some("--test-z-image") if studio_ml::HAS_TEST_PROVIDER => {
                    providers.test_z_image = true;
                }
                Some(flag @ "--test-loopback-port") if studio_ml::HAS_TEST_PROVIDER => {
                    let port = number(flag, value(flag)?, "a port number")?;
                    providers.loopback_port = Some(port);
                }
                Some(
                    flag @ ("--test-provider-latency-ms"
                    | "--test-provider-progress-steps"
                    | "--test-provider-cloud"
                    | "--test-provider-metered"
                    | "--test-provider-other-model"
                    | "--test-provider-steered"
                    | "--test-provider-faces"
                    | "--test-provider-sounds"
                    | "--test-provider-3d"
                    | "--test-provider-accounts"
                    | "--test-z-image"
                    | "--test-loopback-port"),
                ) => require_test_build(flag)?,
                _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
            }
        }
        if !headless && (port.is_some() || token_file.is_some() || keys_file.is_some()) {
            return Err("--port, --token-file and --keys-file need --headless".to_owned());
        }
        if !headless && allow_model_downloads {
            return Err("--allow-model-downloads needs --headless: the desktop always may".into());
        }
        let cache_dir = match cache_dir {
            Some(dir) => dir,
            None => user_dir(UserDir::Cache)
                .ok_or("no platform cache directory could be found; pass --cache-dir <path>")?,
        };
        let models = StoreConfig {
            jobs_download: !headless || allow_model_downloads,
            ..weight_store(models_dir, licences_file)?
        };
        let consents_file = match consents_file {
            Some(file) => file,
            None => config_file(CONSENTS_FILE, "--consents-file")?,
        };
        let job_limits_file = match job_limits_file {
            Some(file) => file,
            None => config_file(JOB_LIMITS_FILE, "--job-limits-file")?,
        };
        let (mode, keys) = if headless {
            let token_file = match token_file {
                Some(file) => file,
                None => config_file("engine.token", "--token-file")?,
            };
            let keys_file =
                keys_file.unwrap_or_else(|| token_file.with_file_name("provider-keys.json"));
            let server = ServerConfig {
                port: port.unwrap_or(DEFAULT_PORT),
                token_file,
            };
            (
                Mode::Headless(server),
                KeyStorage::EnvironmentThenFile(keys_file),
            )
        } else {
            (Mode::Desktop, KeyStorage::CredentialStore)
        };
        let terms_file = cache_dir.join(FAL_TERMS_FILE);
        Ok(Launch {
            app: AppConfig {
                cache_dir,
                models,
                keys,
                consents_file,
                job_limits_file,
                providers: ProvidersConfig {
                    fal_terms_file: Some(terms_file),
                    refresh_prices,
                    ..providers
                },
                cpu_only,
            },
            mode,
        })
    }
}

/// Where the weights of local Models are kept, unless flags say otherwise.
/// No Job downloads any.
pub(crate) fn weight_store(
    models_dir: Option<PathBuf>,
    licences_file: Option<PathBuf>,
) -> Result<StoreConfig, String> {
    Ok(StoreConfig {
        dir: match models_dir {
            Some(dir) => dir,
            None => user_dir(UserDir::Data)
                .map(|dir| dir.join("models"))
                .ok_or("no platform data directory could be found; pass --models-dir <path>")?,
        },
        licences_file: match licences_file {
            Some(file) => file,
            None => config_file(LICENCES_FILE, "--licenses-file")?,
        },
        jobs_download: false,
    })
}

/// Where the file `name` is kept, which is the user's and not a project's,
/// unless `flag` says otherwise.
fn config_file(name: &str, flag: &str) -> Result<PathBuf, String> {
    user_dir(UserDir::Config)
        .map(|dir| dir.join(name))
        .ok_or_else(|| format!("no platform config directory could be found; pass {flag} <path>"))
}

/// Refuses `flag` in a build without the test Provider.
pub(crate) fn require_test_build(flag: &str) -> Result<(), String> {
    if studio_ml::HAS_TEST_PROVIDER {
        return Ok(());
    }
    Err(format!(
        "{flag} needs a build with the test Provider (--features test-provider)"
    ))
}

/// Parses `flag`'s `raw` value as a number, or says it needs `what`.
pub(crate) fn number<T: std::str::FromStr>(
    flag: &str,
    raw: OsString,
    what: &str,
) -> Result<T, String> {
    raw.to_str()
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| format!("{flag} needs {what}, got {}", raw.to_string_lossy()))
}

enum UserDir {
    Cache,
    Config,
    /// What is large and no cache.
    Data,
}

/// `<platform dir>/creative-studio`, for this user only. On Windows all
/// kinds share Local AppData, so each gets a subfolder. On macOS there is one
/// place for both configuration and data.
fn user_dir(kind: UserDir) -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = |sub: &str| env("HOME").map(|home| PathBuf::from(home).join(sub));
    let base = if cfg!(target_os = "windows") {
        // All live under Local AppData, so each needs its own folder:
        // clearing the cache must not take the token with it.
        let sub = match kind {
            UserDir::Cache => "cache",
            UserDir::Config => "config",
            UserDir::Data => "data",
        };
        return env("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("creative-studio").join(sub));
    } else if cfg!(target_os = "macos") {
        match kind {
            UserDir::Cache => home("Library/Caches"),
            UserDir::Config | UserDir::Data => home("Library/Application Support"),
        }
    } else {
        let (var, fallback) = match kind {
            UserDir::Cache => ("XDG_CACHE_HOME", ".cache"),
            UserDir::Config => ("XDG_CONFIG_HOME", ".config"),
            UserDir::Data => ("XDG_DATA_HOME", ".local/share"),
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
            "--keys-file",
            "/tmp/k",
            "--consents-file",
            "/tmp/consents",
            "--job-limits-file",
            "/tmp/limits",
            "--port",
            "0",
            "--models-dir",
            "/tmp/m",
            "--licenses-file",
            "/tmp/l",
        ])
        .unwrap();

        assert_eq!(launch.app.cache_dir, PathBuf::from("/tmp/c"));
        let models = StoreConfig {
            dir: PathBuf::from("/tmp/m"),
            licences_file: PathBuf::from("/tmp/l"),
            jobs_download: false,
        };
        assert_eq!(launch.app.models, models);
        let server = ServerConfig {
            port: 0,
            token_file: PathBuf::from("/tmp/t"),
        };
        assert_eq!(launch.mode, Mode::Headless(server));
        assert_eq!(
            launch.app.keys,
            KeyStorage::EnvironmentThenFile(PathBuf::from("/tmp/k"))
        );
        assert_eq!(launch.app.consents_file, PathBuf::from("/tmp/consents"));
        assert_eq!(launch.app.job_limits_file, PathBuf::from("/tmp/limits"));
        let providers = ProvidersConfig {
            fal_terms_file: Some(PathBuf::from("/tmp/c/fal-terms.json")),
            refresh_prices: true,
            ..ProvidersConfig::default()
        };
        assert_eq!(launch.app.providers, providers);
    }

    #[test]
    fn a_headless_engine_keeps_keys_beside_its_token_unless_told_otherwise() {
        let launch = launch(&[
            "--headless",
            "--cache-dir",
            "/tmp/c",
            "--token-file",
            "/tmp/private/engine.token",
        ])
        .unwrap();

        assert_eq!(
            launch.app.keys,
            KeyStorage::EnvironmentThenFile(PathBuf::from("/tmp/private/provider-keys.json"))
        );
    }

    /// They are the user's, whichever mode the engine runs in, and wherever a
    /// headless one is told to keep its token.
    #[test]
    fn what_the_user_chose_is_kept_together_in_their_config_folder() {
        let desktop = launch(&[]).unwrap().app;
        let headless = launch(&["--headless", "--token-file", "/tmp/private/engine.token"]);
        let default = launch(&["--headless"]).unwrap();

        let Mode::Headless(server) = default.mode else {
            panic!("expected Headless, got {:?}", default.mode);
        };
        let consents = server.token_file.with_file_name("consents.json");
        assert_eq!(desktop.consents_file, consents);
        assert_eq!(headless.unwrap().app.consents_file, consents);
        assert_eq!(default.app.consents_file, consents);
        let licences = desktop.models.licences_file;
        assert_eq!(licences.parent(), consents.parent());
        assert_eq!(desktop.job_limits_file.parent(), consents.parent());
    }

    #[test]
    fn only_a_headless_engine_has_to_be_told_that_its_jobs_may_download() {
        let may = |args: &[&str]| launch(args).map(|launch| launch.app.models.jobs_download);

        assert_eq!(may(&[]), Ok(true));
        assert_eq!(may(&["--headless"]), Ok(false));
        assert_eq!(may(&["--headless", "--allow-model-downloads"]), Ok(true));
        assert!(may(&["--allow-model-downloads"]).is_err());
    }

    /// Whatever empties the cache must not take gigabytes of weights with it.
    #[test]
    fn weights_are_kept_apart_from_the_cache_for_the_desktop_too() {
        let launch = launch(&[]).unwrap();

        let (models, cache) = (&launch.app.models.dir, &launch.app.cache_dir);
        assert!(models.ends_with("models"), "{}", models.display());
        assert!(!models.starts_with(cache), "{}", models.display());
        assert!(!cache.starts_with(models), "{}", cache.display());
        let licences = &launch.app.models.licences_file;
        assert!(!licences.starts_with(cache), "{}", licences.display());
        assert!(!licences.starts_with(models), "{}", licences.display());
    }

    #[test]
    fn local_models_use_the_gpu_unless_told_not_to() {
        let cpu_only = |args: &[&str]| launch(args).map(|launch| launch.app.cpu_only);

        assert_eq!(cpu_only(&[]), Ok(false));
        assert_eq!(cpu_only(&["--headless"]), Ok(false));
        assert_eq!(cpu_only(&["--headless", "--cpu-only"]), Ok(true));
    }

    /// This crate's tests build `studio-ml` with the test Provider.
    #[test]
    fn a_test_builds_own_settings_come_from_flags() {
        let launch = launch(&[
            "--headless",
            "--cache-dir",
            "/tmp/c",
            "--test-provider-latency-ms",
            "250",
            "--test-provider-progress-steps",
            "5",
            "--test-provider-cloud",
            "--test-provider-metered",
            "--test-provider-other-model",
            "--test-provider-steered",
            "--test-provider-faces",
            "--test-provider-sounds",
            "--test-provider-3d",
            "--test-provider-accounts",
            "--test-z-image",
            "--test-loopback-port",
            "4000",
        ])
        .unwrap();

        assert_eq!(launch.app.providers.loopback_port, Some(4000));
        assert!(launch.app.providers.test_z_image);

        let test_provider = launch.app.providers.test_provider;
        assert_eq!(test_provider.latency, Duration::from_millis(250));
        assert_eq!(test_provider.progress_steps, 5);
        assert!(test_provider.cloud);
        assert!(test_provider.metered);
        assert!(test_provider.other_model);
        assert!(test_provider.steered);
        assert!(test_provider.faces);
        assert!(test_provider.sounds);
        assert!(test_provider.three_d);
        assert!(test_provider.accounts);
    }

    #[test]
    fn no_mode_flag_is_the_desktop_workspace() {
        let launch = launch(&["--cache-dir", "/tmp/c"]).unwrap();

        assert_eq!(launch.mode, Mode::Desktop);
        assert_eq!(launch.app.keys, KeyStorage::CredentialStore);
        assert_eq!(launch.app.cache_dir, PathBuf::from("/tmp/c"));
    }

    #[test]
    fn unknown_incomplete_or_misplaced_flags_are_refused() {
        assert!(launch(&["--headless", "--bogus"]).is_err());
        assert!(launch(&["--headless", "--cache-dir"]).is_err());
        assert!(launch(&["--headless", "--port", "70000"]).is_err());
        assert!(launch(&["--port", "0"]).is_err());
        assert!(launch(&["--token-file", "/tmp/t"]).is_err());
        assert!(launch(&["--keys-file", "/tmp/k"]).is_err());
        assert!(launch(&["--headless", "--test-provider-latency-ms", "-1"]).is_err());
        assert!(launch(&["--headless", "--test-provider-progress-steps", "x"]).is_err());
        assert!(launch(&["--headless", "--test-loopback-port", "70000"]).is_err());
    }
}
