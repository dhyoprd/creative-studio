//! Engine: Providers, Endpoints and local Models. Every Provider adapter
//! lives here (ADR-0004); `studio-app` registers what [`providers`] returns.

use std::sync::Arc;
use std::time::Duration;

use studio_core::Provider;

pub mod onnx_runtime;
#[cfg(feature = "test-provider")]
pub mod test_provider;

/// Whether this build has the test Provider: the `test-provider` feature.
pub const HAS_TEST_PROVIDER: bool = cfg!(feature = "test-provider");

/// How the Providers this crate offers are set up. The composition root
/// fills it from flags or a test.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProvidersConfig {
    /// Used only if the build has the test Provider ([`HAS_TEST_PROVIDER`]).
    pub test_provider: TestProviderConfig,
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
    /// Whether its Endpoints say that they aren't on this machine, as a cloud
    /// Provider's do. Nothing leaves it all the same.
    pub cloud: bool,
}

/// Every Provider this build offers, set up as `config` says. The test
/// Provider is among them only with the `test-provider` feature.
pub fn providers(config: &ProvidersConfig) -> Vec<Arc<dyn Provider>> {
    #[cfg(feature = "test-provider")]
    {
        vec![Arc::new(test_provider::TestProvider::new(
            config.test_provider,
        ))]
    }
    #[cfg(not(feature = "test-provider"))]
    {
        let _ = config;
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use studio_core::Capability;

    use super::*;

    fn text_to_video_endpoints() -> Vec<studio_core::EndpointDescriptor> {
        providers(&ProvidersConfig::default())
            .iter()
            .flat_map(|p| p.endpoints())
            .filter(|e| e.offers(Capability::TextToVideo))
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

    /// Run alone (`cargo test -p studio-ml`), nothing turns the feature on,
    /// as in a release build of `studio-app`.
    #[cfg(not(feature = "test-provider"))]
    #[test]
    fn without_the_feature_there_is_no_test_provider() {
        assert_eq!(text_to_video_endpoints(), []);
        assert!(providers(&ProvidersConfig::default()).is_empty());
    }
}
