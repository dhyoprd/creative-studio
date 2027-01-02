//! Engine: Providers, Endpoints and local Models. Every Provider adapter
//! lives here (ADR-0004); `studio-app` registers what [`providers`] returns.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use studio_core::{KeyChecker, KeyReader, KeyedProvider, Provider, ProviderId};

use crate::key_check::{KeyChecks, KeyQuestion};
use crate::local::{Devices, LocalProvider};
use crate::weights::Store;

mod camera;
mod characters;
mod elevenlabs;
mod fal;
mod fetch;
pub mod http;
mod job_input;
mod key_check;
pub mod local;
#[cfg(feature = "test-provider")]
pub mod loopback;
pub mod onnx_runtime;
#[cfg(feature = "test-provider")]
pub mod test_provider;
pub mod weights;

/// Whether this build has the test Provider: the `test-provider` feature.
pub const HAS_TEST_PROVIDER: bool = cfg!(feature = "test-provider");

/// fal's Provider id, which its adapter answers to.
pub const FAL: &str = "fal";
/// ElevenLabs' Provider id, which its adapter answers to.
pub const ELEVENLABS: &str = "elevenlabs";

/// The Providers that take a Provider Key (ADR-0034), in the order clients
/// list them. The test Provider is among them if `config` gives it accounts.
pub fn keyed_providers(config: &ProvidersConfig) -> Vec<KeyedProvider> {
    let keyed = |id: &str, name: &str, key_variable: &str| KeyedProvider {
        id: ProviderId(id.to_owned()),
        name: name.to_owned(),
        key_variable: key_variable.to_owned(),
    };
    #[allow(unused_mut, reason = "without the feature nothing joins them")]
    let mut providers = vec![
        keyed(FAL, "fal", "FAL_KEY"),
        keyed(ELEVENLABS, "ElevenLabs", "ELEVENLABS_API_KEY"),
    ];
    #[cfg(feature = "test-provider")]
    if config.test_provider.accounts {
        providers.push(keyed(
            test_provider::PROVIDER,
            "Test",
            "STUDIO_TEST_PROVIDER_KEY",
        ));
    }
    let _ = config;
    providers
}

/// How the Providers this crate offers are set up. The composition root
/// fills it from flags or a test.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProvidersConfig {
    /// Used only if the build has the test Provider ([`HAS_TEST_PROVIDER`]).
    pub test_provider: TestProviderConfig,
    /// The port on this machine that stands in for every host the cloud
    /// adapters talk to, over plain HTTP: a loopback server's. Without
    /// the test Provider's feature nothing reads it, and every request goes
    /// to its own host over HTTPS.
    pub loopback_port: Option<u16>,
    /// The per-user file in which fal's adapter remembers what fal's servers
    /// have of the user's media, so as not to upload it again. It holds links
    /// that open those media, and can be deleted at any time. Without one,
    /// the adapter remembers only as long as it lives.
    pub fal_links_file: Option<PathBuf>,
    /// Whether the local Provider also serves Z-Image-Turbo on fixture
    /// weights, `weights::fixtures::Z_IMAGES`. Used only if the build has the
    /// test Provider ([`HAS_TEST_PROVIDER`]).
    pub test_z_image: bool,
    /// The per-user file in which fal's adapter keeps what fal last said that
    /// its Models cost and when they retire. It can be deleted at any time.
    /// Without one, the adapter remembers only as long as it lives.
    pub fal_terms_file: Option<PathBuf>,
    /// Whether to ask the cloud Providers what their Models cost now, at most
    /// once a day. Otherwise what is last known holds, or else the catalog.
    pub refresh_prices: bool,
}

/// How the test Provider's Jobs behave over time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestProviderConfig {
    /// About how long each Job takes, shared between its polls.
    pub latency: Duration,
    /// How many polls report progress before the one that finishes the Job.
    pub progress_steps: u32,
    /// Whether its Jobs are gone with it, as those of a Provider that runs
    /// them in this process are. Otherwise another instance can carry on
    /// with a Job from its handle.
    pub forgetful: bool,
    /// Whether it also serves its metered Endpoints, one more for each
    /// Capability, which have prices and limits like a vendor's. Routing then
    /// finds two of each.
    pub metered: bool,
    /// Whether it also serves an Endpoint of another Model.
    pub other_model: bool,
    /// Whether it also serves its steered Endpoints: those that take more
    /// than a prompt and a first image.
    pub steered: bool,
    /// Whether it also finds made-up faces and tells them apart.
    pub faces: bool,
    /// Whether it also makes sounds.
    pub sounds: bool,
    /// Whether it also makes meshes and splats of images.
    pub three_d: bool,
    /// Whether it takes a Provider Key, for one of its accounts, and clones
    /// Voices there if it makes sounds.
    pub accounts: bool,
    /// Whether its Endpoints say that they aren't on this machine, as a cloud
    /// Provider's do. Nothing leaves it all the same.
    pub cloud: bool,
}

/// What tells a good key of each of [`keyed_providers`] from a bad one. The
/// test Provider takes any.
const KEY_QUESTIONS: &[KeyQuestion] = &[fal::KEY_QUESTION, elevenlabs::KEY_QUESTION];

/// Checks the keys of [`keyed_providers`], which it reads from `keys` when it
/// makes the call.
pub fn key_checker(config: &ProvidersConfig, keys: Arc<dyn KeyReader>) -> Arc<dyn KeyChecker> {
    Arc::new(KeyChecks {
        http: http::Http::new(config),
        keys,
        questions: KEY_QUESTIONS,
    })
}

/// Every Provider this build offers, set up as `config` says. The test
/// Provider is among them only with the `test-provider` feature. The cloud
/// adapters read their Provider Keys from `keys`, each time they make a call.
/// `weights` is where the Models that run on this machine have theirs, and
/// `devices` what they run on.
pub fn providers(
    config: &ProvidersConfig,
    keys: Arc<dyn KeyReader>,
    weights: Arc<Store>,
    devices: Devices,
) -> Vec<Arc<dyn Provider>> {
    vec![
        #[cfg(feature = "test-provider")]
        Arc::new(test_provider::TestProvider::with_keys(
            config.test_provider,
            keys.clone(),
        )),
        Arc::new(fal::Fal::new(
            http::Http::new(config),
            keys.clone(),
            config.fal_links_file.clone(),
            fal::Terms::new(config.fal_terms_file.clone(), config.refresh_prices),
        )),
        Arc::new(elevenlabs::ElevenLabs::new(http::Http::new(config), keys)),
        Arc::new(LocalProvider::new(weights, devices)),
    ]
}

#[cfg(test)]
mod tests {
    use studio_core::{Capability, ProviderKey, SecretError};

    use super::*;
    use crate::weights::StoreConfig;

    /// A user with no Provider Key.
    struct NoKeys;

    impl KeyReader for NoKeys {
        fn read(&self, _: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
            Ok(None)
        }
    }

    fn default_providers() -> Vec<Arc<dyn Provider>> {
        let config = ProvidersConfig::default();
        // Nothing here looks at the weights, so nothing makes the folder.
        let nowhere = StoreConfig {
            dir: "no-models".into(),
            licences_file: "no-licences.json".into(),
            jobs_download: false,
        };
        let weights = Store::new(nowhere, weights::catalog(), &config);
        let devices = Devices::cpu_only();
        providers(&config, Arc::new(NoKeys), Arc::new(weights), devices)
    }

    /// Those of everyone but fal.
    fn text_to_video_endpoints() -> Vec<studio_core::EndpointDescriptor> {
        default_providers()
            .iter()
            .flat_map(|p| p.endpoints())
            .filter(|e| e.offers(Capability::TextToVideo) && e.provider.0 != FAL)
            .collect()
    }

    #[cfg(feature = "test-provider")]
    #[test]
    fn with_the_feature_the_test_provider_offers_one_local_priced_text_to_video_endpoint() {
        let endpoints = text_to_video_endpoints();

        assert_eq!(endpoints.len(), 1);
        let endpoint = &endpoints[0];
        assert_eq!(endpoint.id.0, test_provider::ENDPOINT);
        assert!(endpoint.local);
        assert!(endpoint.est_cost_usd > 0.0);
        assert_eq!(
            endpoints,
            text_to_video_endpoints(),
            "its Endpoint is fixed"
        );
    }

    #[test]
    fn every_provider_that_takes_a_key_can_have_it_checked() {
        let keyed: Vec<_> = keyed_providers(&ProvidersConfig::default())
            .into_iter()
            .map(|p| p.id.0)
            .collect();
        let asked: Vec<_> = KEY_QUESTIONS.iter().map(|q| q.provider).collect();

        assert_eq!(asked, keyed);
    }

    /// Run alone (`cargo test -p studio-ml`), nothing turns the feature on,
    /// as in a release build of `studio-app`.
    #[cfg(not(feature = "test-provider"))]
    #[test]
    fn without_the_feature_there_is_no_test_provider() {
        let providers: Vec<_> = default_providers().iter().map(|p| p.id().0).collect();

        assert_eq!(text_to_video_endpoints(), []);
        assert_eq!(providers, [FAL, ELEVENLABS, local::PROVIDER]);
    }

    #[cfg(not(feature = "test-provider"))]
    #[test]
    fn without_the_feature_there_are_no_fixture_weights() {
        let endpoints = weights::catalog().into_iter().map(|m| m.endpoint.0);
        let fixtures: Vec<_> = endpoints.filter(|id| id.starts_with("test/")).collect();

        assert!(fixtures.is_empty(), "{fixtures:?}");
    }

    #[test]
    fn a_model_is_rated_the_same_here_and_in_the_cloud() {
        let endpoints: Vec<_> = default_providers()
            .iter()
            .flat_map(|p| p.endpoints())
            .collect();
        let of_it = endpoints.iter().filter(|e| e.model.0 == "z-image-turbo");
        let (here, there): (Vec<_>, Vec<_>) = of_it.partition(|e| e.local);

        assert_eq!(here.len(), local::Z_IMAGE_TURBO.len(), "each build");
        for build in here {
            assert_eq!(build.quality, there[0].quality, "{}", build.id);
            assert!(build.quality > 0.0);
        }
    }

    #[test]
    fn every_local_endpoint_has_its_weights_in_the_catalog() {
        let manifests = weights::catalog();
        let endpoints = default_providers()
            .into_iter()
            .flat_map(|p| p.endpoints())
            .filter(|e| e.provider.0 == local::PROVIDER);

        for endpoint in endpoints {
            let manifest = manifests.iter().find(|m| m.endpoint == endpoint.id);
            let manifest = manifest.unwrap_or_else(|| panic!("no weights for {}", endpoint.id));
            assert_eq!(manifest.model, endpoint.model);
            // They are part of the cache key.
            for file in &manifest.files {
                let hash = file.sha256.to_string();
                assert!(endpoint.model_hash.contains(&hash), "{}", file.name);
            }
        }
    }
}
