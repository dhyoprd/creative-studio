//! Engine: Providers, Endpoints and local Models. Every Provider adapter
//! lives here (ADR-0004); `studio-app` registers what [`providers`] returns.

use std::sync::Arc;

use studio_core::Provider;

#[cfg(feature = "test-provider")]
pub mod test_provider;

/// Every Provider this build offers. The test Provider is among them only
/// with the `test-provider` feature.
pub fn providers() -> Vec<Arc<dyn Provider>> {
    #[cfg(feature = "test-provider")]
    {
        vec![Arc::new(test_provider::TestProvider)]
    }
    #[cfg(not(feature = "test-provider"))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use studio_core::Capability;

    use super::*;

    fn text_to_video_endpoints() -> Vec<studio_core::EndpointDescriptor> {
        providers()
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
        assert!(providers().is_empty());
    }
}
