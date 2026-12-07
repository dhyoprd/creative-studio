//! Routing (ADR-0004): choosing, at compile time, the Endpoint that fulfils
//! a Node's Capability.

use crate::providers::{Capability, EndpointDescriptor, EndpointId};

/// A project's rules for Routing. M1 has only the fixed default, which
/// allows local Providers only; Provider allow-lists, rights, presets,
/// scoring and the budget come with real Routing in M3.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoutingPolicy {
    /// Whether an unpinned Node may be routed to a non-local Endpoint.
    pub allow_cloud: bool,
}

impl RoutingPolicy {
    /// Whether the policy lets Routing choose `endpoint` unpinned.
    fn allows(&self, endpoint: &EndpointDescriptor) -> bool {
        endpoint.local || self.allow_cloud
    }
}

/// Why no Endpoint could be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingError {
    /// The pin names no registered Endpoint, such as a retired one.
    UnknownEndpoint(EndpointId),
    /// The pinned Endpoint doesn't offer the Capability.
    PinLacksCapability(EndpointId),
    /// No Endpoint under the policy offers the Capability.
    NoEligibleEndpoint,
    /// Several Endpoints are eligible and the M1 policy can't rank them, so
    /// the Node must be pinned to one.
    Ambiguous(Vec<EndpointId>),
}

/// The Endpoint that fulfils `capability`: the pinned one if there is a pin,
/// otherwise the single one the policy allows that offers it.
pub fn route<'a>(
    capability: Capability,
    pin: Option<&EndpointId>,
    policy: &RoutingPolicy,
    endpoints: &'a [EndpointDescriptor],
) -> Result<&'a EndpointDescriptor, RoutingError> {
    if let Some(pin) = pin {
        let pinned = endpoints
            .iter()
            .find(|e| &e.id == pin)
            .ok_or_else(|| RoutingError::UnknownEndpoint(pin.clone()))?;
        return if pinned.offers(capability) {
            Ok(pinned)
        } else {
            Err(RoutingError::PinLacksCapability(pin.clone()))
        };
    }
    let eligible: Vec<_> = endpoints
        .iter()
        .filter(|e| e.offers(capability) && policy.allows(e))
        .collect();
    match eligible.as_slice() {
        [] => Err(RoutingError::NoEligibleEndpoint),
        [only] => Ok(only),
        several => Err(RoutingError::Ambiguous(
            several.iter().map(|e| e.id.clone()).collect(),
        )),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::providers::{ModelId, ProviderId};

    pub(crate) fn endpoint(id: &str, capabilities: &[Capability]) -> EndpointDescriptor {
        EndpointDescriptor {
            id: EndpointId(id.to_owned()),
            provider: ProviderId("test".to_owned()),
            model: ModelId("procedural".to_owned()),
            model_hash: format!("{id}-hash"),
            capabilities: capabilities.to_vec(),
            local: true,
            est_cost_usd: 0.25,
            quality: 0.5,
        }
    }

    fn id(id: &str) -> EndpointId {
        EndpointId(id.to_owned())
    }

    const T2V: Capability = Capability::TextToVideo;

    #[test]
    fn the_single_eligible_endpoint_is_chosen() {
        let endpoints = [endpoint("other", &[]), endpoint("t2v", &[T2V])];

        let routed = route(T2V, None, &RoutingPolicy::default(), &endpoints);

        assert_eq!(routed.map(|e| &e.id), Ok(&id("t2v")));
    }

    #[test]
    fn a_pin_wins_over_other_eligible_endpoints() {
        let endpoints = [endpoint("a", &[T2V]), endpoint("b", &[T2V])];

        let routed = route(T2V, Some(&id("b")), &RoutingPolicy::default(), &endpoints);

        assert_eq!(routed.map(|e| &e.id), Ok(&id("b")));
    }

    #[test]
    fn no_eligible_endpoint_is_an_error() {
        let endpoints = [endpoint("other", &[])];

        let routed = route(T2V, None, &RoutingPolicy::default(), &endpoints);

        assert_eq!(routed, Err(RoutingError::NoEligibleEndpoint));
    }

    #[test]
    fn a_pin_to_an_unknown_endpoint_is_an_error_even_if_another_is_eligible() {
        let endpoints = [endpoint("t2v", &[T2V])];

        let routed = route(
            T2V,
            Some(&id("retired")),
            &RoutingPolicy::default(),
            &endpoints,
        );

        assert_eq!(routed, Err(RoutingError::UnknownEndpoint(id("retired"))));
    }

    #[test]
    fn a_pin_to_an_endpoint_without_the_capability_is_an_error() {
        let endpoints = [endpoint("other", &[]), endpoint("t2v", &[T2V])];

        let routed = route(
            T2V,
            Some(&id("other")),
            &RoutingPolicy::default(),
            &endpoints,
        );

        assert_eq!(routed, Err(RoutingError::PinLacksCapability(id("other"))));
    }

    #[test]
    fn the_default_policy_routes_only_to_local_endpoints_but_a_pin_still_wins() {
        let cloud = EndpointDescriptor {
            local: false,
            ..endpoint("cloud", &[T2V])
        };
        let endpoints = [cloud, endpoint("local", &[T2V])];
        let policy = RoutingPolicy::default();

        let routed = route(T2V, None, &policy, &endpoints);
        let pinned = route(T2V, Some(&id("cloud")), &policy, &endpoints);

        assert_eq!(routed.map(|e| &e.id), Ok(&id("local")));
        assert_eq!(pinned.map(|e| &e.id), Ok(&id("cloud")));
    }

    #[test]
    fn several_eligible_endpoints_without_a_pin_are_ambiguous() {
        let endpoints = [endpoint("a", &[T2V]), endpoint("b", &[T2V])];

        let routed = route(T2V, None, &RoutingPolicy::default(), &endpoints);

        assert_eq!(routed, Err(RoutingError::Ambiguous(vec![id("a"), id("b")])));
    }
}
