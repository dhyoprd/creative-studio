//! Routing (ADR-0004): choosing, at compile time, the Endpoint that fulfils
//! a Node's Capability, and saying why each other one was ruled out.
//!
//! It is a pure function of the catalog, the project's [`RoutingPolicy`],
//! what the Node asks for and the [`Circumstances`], so the same graph is
//! routed the same way until one of them changes.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compile::CompileWarning;
use crate::date::Date;
use crate::fitting::{LimitUnmet, Wishes};
use crate::machine::{ComputeDevice, DeviceNeed, Machine};
use crate::money::Usd;
use crate::pricing::Estimate;
use crate::providers::{
    Capability, EndpointDescriptor, EndpointId, OutputRights, ProviderId, Quote, UsageTerms,
};

/// A project's rules for Routing and for what a Run may cost. Changing them
/// affects the next compile only: Takes stay as they are, and nothing
/// becomes Stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoutingPolicy {
    /// What to favour among the Endpoints the other rules leave.
    pub preset: RoutingPreset,
    /// How far from this machine a Job may go.
    pub reach: Reach,
    /// The only Providers that may be used. Without it every one may,
    /// including those a later release adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_providers: Option<BTreeSet<ProviderId>>,
    /// Whether to use only Endpoints whose output is known to be free for
    /// paid work: by the Model's licence and by its Provider's terms, without
    /// exceptions.
    pub commercial_only: bool,
    /// The most one Job may be estimated to cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_job_cap: Option<Usd>,
    /// The most the project may spend in all, counted as [`Spend`] does. A
    /// Run whose new cost would pass it is refused, whatever its user agreed
    /// to, and so is each Job as it is about to be submitted. Only a higher
    /// budget lets them go on. It may be set below what is spent already, and
    /// what costs nothing runs whatever the budget.
    ///
    /// Where a cost is known only as a minimum, that minimum counts, and the
    /// budget must have more left than that. Such a Job can still pass the
    /// budget, by as much as it turns out to cost more.
    ///
    /// Routing doesn't look at it.
    ///
    /// [`Spend`]: crate::Spend
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<Usd>,
    /// A Run whose new cost is above this asks first. Routing doesn't look
    /// at it.
    pub confirm_threshold: Usd,
}

/// A new project's rules.
impl Default for RoutingPolicy {
    fn default() -> RoutingPolicy {
        RoutingPolicy {
            preset: RoutingPreset::Balanced,
            reach: Reach::Any,
            allowed_providers: None,
            commercial_only: false,
            per_job_cap: None,
            budget: None,
            confirm_threshold: Usd::from_cents(100),
        }
    }
}

/// What Routing favours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPreset {
    /// The best Model, whatever it costs. Cost and speed only decide between
    /// near equals.
    Quality,
    /// A good Model for the money.
    Balanced,
    /// The cheapest. Quality and speed only decide between similar prices.
    Economy,
    /// Any Endpoint on this machine before every one that isn't, then as
    /// `balanced`.
    Local,
}

/// How far from this machine a Job may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Anywhere.
    Any,
    /// Nowhere: only Endpoints on this machine.
    LocalOnly,
    /// As `local_only`, and without a connection: nothing may be fetched
    /// first either.
    Offline,
}

/// What Routing has to know that neither the project nor the catalog says.
/// The engine gathers it before a compile, which looks at nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Circumstances {
    /// The day it is, by which Endpoints have retired or not.
    pub today: Date,
    /// What local Endpoints can run on.
    pub machine: Machine,
}

/// An Endpoint that offers the Capability asked for, but was ruled out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Rejection {
    pub endpoint: EndpointId,
    pub reason: RejectionReason,
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.endpoint, self.reason)
    }
}

/// The filter that ruled an Endpoint out, with what it went by. An Endpoint
/// that several would rule out has the first of them, in this order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "filter", rename_all = "snake_case")]
pub enum RejectionReason {
    /// It takes no more Jobs since the day `on`.
    #[error(
        "it retired on {on}{}",
        replacement.as_ref().map(|id| format!(", replaced by {id}")).unwrap_or_default()
    )]
    Retired {
        on: Date,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement: Option<EndpointId>,
    },
    /// The policy's allowed Providers don't include its own.
    #[error("the project doesn't allow the Provider {}", provider.0)]
    ProviderNotAllowed { provider: ProviderId },
    /// It isn't on this machine, and the policy's `reach` ends there.
    #[error(
        "it isn't on this machine, and the project is {}",
        match reach {
            Reach::Offline => "offline",
            Reach::Any | Reach::LocalOnly => "local only",
        }
    )]
    OutOfReach { reach: Reach },
    /// The policy allows commercial rights only, and these aren't known to
    /// be. Without `rights` or `terms`, nobody has checked them.
    #[error("{}", not_commercial(*rights, terms.as_ref()))]
    NotCommercial {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rights: Option<OutputRights>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terms: Option<UsageTerms>,
    },
    /// What the Node asks for goes past one of its limits.
    #[error("{unmet}")]
    LimitUnmet { unmet: LimitUnmet },
    /// It runs on this machine, which has none of the devices it `needs`.
    #[error("it needs {}, and this machine has {}", any_of(needs), all_of(has))]
    NoDevice {
        needs: Vec<DeviceNeed>,
        has: Vec<ComputeDevice>,
    },
    /// Its Job is estimated to cost more than the policy's per-Job cap.
    #[error(
        "its Job would cost {}${}, above the cap of ${cap}",
        if estimate.minimum { "at least " } else { "" },
        estimate.usd
    )]
    OverJobCap { estimate: Estimate, cap: Usd },
}

fn not_commercial(rights: Option<OutputRights>, terms: Option<&UsageTerms>) -> String {
    let rights = match rights {
        Some(OutputRights::Commercial) => None,
        Some(OutputRights::NonCommercial) => {
            Some("its Model's licence allows no commercial use of the output".to_owned())
        }
        None => Some("nobody has checked what its Model's licence allows".to_owned()),
    };
    let terms = match terms {
        Some(UsageTerms::Commercial) => None,
        Some(UsageTerms::Restricted { note }) => {
            Some(format!("its Provider restricts commercial use: {note}"))
        }
        Some(UsageTerms::NonCommercial) => {
            Some("its Provider's terms allow no commercial use".to_owned())
        }
        None => Some("nobody has checked what its Provider's terms allow".to_owned()),
    };
    let problems: Vec<String> = rights.into_iter().chain(terms).collect();
    problems.join(", and ")
}

fn any_of(needs: &[DeviceNeed]) -> String {
    let needs: Vec<String> = needs.iter().map(ToString::to_string).collect();
    needs.join(" or ")
}

fn all_of(devices: &[ComputeDevice]) -> String {
    let devices: Vec<String> = devices.iter().map(ToString::to_string).collect();
    match devices.is_empty() {
        true => "none".to_owned(),
        false => devices.join(", "),
    }
}

/// Why no Endpoint could be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoutingError {
    /// The pin names no registered Endpoint.
    UnknownEndpoint(EndpointId),
    /// The pinned Endpoint doesn't offer the Capability.
    PinLacksCapability(EndpointId),
    /// What was asked for goes past a limit of the pinned Endpoint.
    PinLimitUnmet(EndpointId, LimitUnmet),
    /// Every Endpoint that offers the Capability was ruled out, or there is
    /// none.
    NoEligibleEndpoint(Vec<Rejection>),
}

/// The Endpoint chosen, and those ruled out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Routed {
    pub(crate) endpoint: EndpointDescriptor,
    /// What it will be asked for, and what that costs.
    pub(crate) quote: Quote,
    /// The Endpoints ruled out, by id. Nothing is ruled out for a pin.
    pub(crate) rejected: Vec<Rejection>,
}

/// An Endpoint no filter ruled out.
struct Candidate<'a> {
    endpoint: &'a EndpointDescriptor,
    quote: Quote,
}

/// Chooses among `endpoints` by one project's policy.
#[derive(Clone, Copy)]
pub(crate) struct Router<'a> {
    pub(crate) policy: &'a RoutingPolicy,
    pub(crate) endpoints: &'a [EndpointDescriptor],
    pub(crate) circumstances: &'a Circumstances,
}

impl<'a> Router<'a> {
    /// The Endpoint that fulfils `capability` as `wishes` ask: the pinned one
    /// if there is a pin, otherwise the best of those no filter rules out.
    pub(crate) fn route(
        &self,
        capability: Capability,
        pin: Option<&EndpointId>,
        wishes: &Wishes,
    ) -> Result<Routed, RoutingError> {
        if let Some(pin) = pin {
            return self.pinned(capability, pin, wishes);
        }
        let (eligible, rejected) = self.sort_out(capability, wishes);
        match ranked(self.policy.preset, eligible).into_iter().next() {
            Some(Candidate { endpoint, quote }) => Ok(Routed {
                endpoint: endpoint.clone(),
                quote,
                rejected,
            }),
            None => Err(RoutingError::NoEligibleEndpoint(rejected)),
        }
    }

    /// The Endpoints that offer `capability` but are ruled out for `wishes`,
    /// by id.
    pub(crate) fn rejected(&self, capability: Capability, wishes: &Wishes) -> Vec<Rejection> {
        self.sort_out(capability, wishes).1
    }

    fn pinned(
        &self,
        capability: Capability,
        pin: &EndpointId,
        wishes: &Wishes,
    ) -> Result<Routed, RoutingError> {
        let endpoint = self
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == *pin)
            .ok_or_else(|| RoutingError::UnknownEndpoint(pin.clone()))?;
        if !endpoint.offers(capability) {
            return Err(RoutingError::PinLacksCapability(pin.clone()));
        }
        let quote = endpoint
            .quote(wishes)
            .map_err(|unmet| RoutingError::PinLimitUnmet(pin.clone(), unmet))?;
        Ok(Routed {
            endpoint: endpoint.clone(),
            quote,
            rejected: Vec::new(),
        })
    }

    /// The Endpoints that offer `capability`: those that can take it, and
    /// those that can't, by id.
    fn sort_out(
        &self,
        capability: Capability,
        wishes: &Wishes,
    ) -> (Vec<Candidate<'a>>, Vec<Rejection>) {
        let (mut eligible, mut rejected) = (Vec::new(), Vec::new());
        for endpoint in self.endpoints.iter().filter(|e| e.offers(capability)) {
            match self.judge(endpoint, wishes) {
                Ok(quote) => eligible.push(Candidate { endpoint, quote }),
                Err(reason) => rejected.push(Rejection {
                    endpoint: endpoint.id.clone(),
                    reason,
                }),
            }
        }
        rejected.sort_by(|a, b| a.endpoint.cmp(&b.endpoint));
        (eligible, rejected)
    }

    /// Asks each hard filter in turn. A new one is a variant of
    /// [`RejectionReason`], a function below and a line here, in the same
    /// order. What it needs to know of the moment goes in [`Circumstances`].
    fn judge(
        &self,
        endpoint: &EndpointDescriptor,
        wishes: &Wishes,
    ) -> Result<Quote, RejectionReason> {
        self.not_retired(endpoint)?;
        self.provider_allowed(endpoint)?;
        self.within_reach(endpoint)?;
        self.rights_allowed(endpoint)?;
        let quote = endpoint
            .quote(wishes)
            .map_err(|unmet| RejectionReason::LimitUnmet { unmet })?;
        self.fits_machine(endpoint)?;
        self.within_job_cap(quote.cost)?;
        Ok(quote)
    }

    fn not_retired(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        match &endpoint.retirement {
            Some(retirement) if retirement.on <= self.circumstances.today => {
                Err(RejectionReason::Retired {
                    on: retirement.on,
                    replacement: retirement.replacement.clone(),
                })
            }
            _ => Ok(()),
        }
    }

    fn provider_allowed(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        match &self.policy.allowed_providers {
            Some(allowed) if !allowed.contains(&endpoint.provider) => {
                Err(RejectionReason::ProviderNotAllowed {
                    provider: endpoint.provider.clone(),
                })
            }
            _ => Ok(()),
        }
    }

    fn within_reach(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        match self.policy.reach {
            Reach::LocalOnly | Reach::Offline if !endpoint.local => {
                Err(RejectionReason::OutOfReach {
                    reach: self.policy.reach,
                })
            }
            _ => Ok(()),
        }
    }

    /// Terms with exceptions don't pass: whether the user's work is one of
    /// them is not for the engine to say.
    fn rights_allowed(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        let commercial = endpoint.output_rights == Some(OutputRights::Commercial)
            && endpoint.usage_terms == Some(UsageTerms::Commercial);
        if !self.policy.commercial_only || commercial {
            return Ok(());
        }
        Err(RejectionReason::NotCommercial {
            rights: endpoint.output_rights,
            terms: endpoint.usage_terms.clone(),
        })
    }

    fn fits_machine(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        let machine = &self.circumstances.machine;
        if !endpoint.local || machine.meets_any(&endpoint.devices) {
            return Ok(());
        }
        Err(RejectionReason::NoDevice {
            needs: endpoint.devices.clone(),
            has: machine.devices.clone(),
        })
    }

    /// An estimate that is only a minimum is ruled out once that minimum is
    /// above the cap, because the Job can't cost less. Below it, the Job may
    /// still turn out to cost more, but nobody can say so yet, and ruling it
    /// out would leave no Endpoint that charges by length for any Node whose
    /// input's length isn't known. So it passes, and the Node's cost says
    /// that it is a minimum.
    fn within_job_cap(&self, estimate: Estimate) -> Result<(), RejectionReason> {
        match self.policy.per_job_cap {
            Some(cap) if estimate.usd > cap => Err(RejectionReason::OverJobCap { estimate, cap }),
            _ => Ok(()),
        }
    }
}

/// What a point of quality, cost and latency counts for, each from 0 to 1.
struct Weights {
    quality: f64,
    cost: f64,
    latency: f64,
}

impl RoutingPreset {
    const fn weights(self) -> Weights {
        match self {
            RoutingPreset::Quality => Weights {
                quality: 1.0,
                cost: 0.02,
                latency: 0.02,
            },
            RoutingPreset::Balanced | RoutingPreset::Local => Weights {
                quality: 1.0,
                cost: 0.5,
                latency: 0.25,
            },
            RoutingPreset::Economy => Weights {
                quality: 0.1,
                cost: 1.0,
                latency: 0.05,
            },
        }
    }
}

/// The candidates, best first.
///
/// With the *Local* preset, those on this machine come first. Next, those
/// that make the shape asked for come before those that make a wider one
/// (ADR-0032). Then the higher score, and last the lower id.
///
/// The score takes cost and latency as shares of the highest among the
/// candidates, so it goes by how many times dearer or slower one is, and one
/// that is hardly dearer hardly loses by it. An Endpoint that doesn't say
/// how long it takes counts as the slowest that does.
fn ranked(preset: RoutingPreset, mut candidates: Vec<Candidate<'_>>) -> Vec<Candidate<'_>> {
    let costs = candidates.iter().map(Candidate::expected_cost);
    let dearest = costs.fold(0.0, f64::max);
    let latencies = candidates.iter().filter_map(Candidate::latency);
    let slowest = latencies.fold(0.0, f64::max);
    let share = |part: f64, whole: f64| if whole > 0.0 { part / whole } else { 0.0 };
    let weights = preset.weights();
    let score = |candidate: &Candidate<'_>| {
        let latency = candidate.latency().unwrap_or(slowest);
        let score = weights.quality * candidate.quality()
            - weights.cost * share(candidate.expected_cost(), dearest)
            - weights.latency * share(latency, slowest);
        // In millionths, so that rounding errors neither break a tie nor
        // make one.
        (score * 1e6).round() as i64
    };
    candidates.sort_by_cached_key(|candidate| {
        (
            preset == RoutingPreset::Local && !candidate.endpoint.local,
            candidate.makes_a_wider_shape(),
            Reverse(score(candidate)),
            candidate.endpoint.id.clone(),
        )
    });
    candidates
}

impl Candidate<'_> {
    /// From 0 to 1.
    fn quality(&self) -> f64 {
        finite(self.endpoint.quality).map_or(0.0, |quality| quality.min(1.0))
    }

    /// What its Job is likely to cost, in billionths of a dollar. An estimate
    /// that is only a minimum may be of nothing at all, and would make the
    /// Endpoint look free: there it is what a typical Job costs, if that is
    /// more.
    fn expected_cost(&self) -> f64 {
        let Estimate { usd, minimum } = self.quote.cost;
        let likely = match minimum {
            true => usd.max(Usd::from_f32(self.endpoint.est_cost_usd)),
            false => usd,
        };
        likely.as_nanos() as f64
    }

    /// In seconds.
    fn latency(&self) -> Option<f64> {
        self.endpoint.typical_latency_secs.and_then(finite)
    }

    fn makes_a_wider_shape(&self) -> bool {
        let warnings = &self.quote.fitted.warnings;
        warnings
            .iter()
            .any(|warning| matches!(warning, CompileWarning::WiderAspect { .. }))
    }
}

/// `figure` of the catalog's as a number to reckon with: not negative, and
/// `None` if it is no number.
fn finite(figure: f32) -> Option<f64> {
    figure.is_finite().then(|| f64::from(figure).max(0.0))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fitting::{Aspect, Limits, ResolutionChoice};
    use crate::machine::DeviceTier;
    use crate::model::{Format, Resolution};
    use crate::pricing::{Price, PriceUnit};
    use crate::providers::Retirement;
    use crate::time::Rational;

    const T2V: Capability = Capability::TextToVideo;
    const TODAY: Date = Date::new(2026, 12, 23).unwrap();

    pub(crate) fn endpoint(id: &str, capabilities: &[Capability]) -> EndpointDescriptor {
        EndpointDescriptor {
            local: true,
            est_cost_usd: 0.25,
            quality: 0.5,
            ..EndpointDescriptor::new(
                id,
                "test",
                "procedural",
                &format!("{id}-hash"),
                capabilities,
            )
        }
    }

    /// A day on a machine with nothing but a CPU.
    pub(crate) fn circumstances() -> Circumstances {
        Circumstances {
            today: TODAY,
            machine: Machine::default(),
        }
    }

    /// A cloud Endpoint of this quality that makes video for `cents` a Job
    /// in `latency` seconds.
    fn cloud(id: &str, quality: f32, cents: u64, latency: f32) -> EndpointDescriptor {
        EndpointDescriptor {
            quality,
            price: Some(Price::new(Usd::from_cents(cents), PriceUnit::Job, TODAY)),
            typical_latency_secs: Some(latency),
            ..EndpointDescriptor::new(id, "fal", id, "1", &[T2V])
        }
    }

    fn on_this_machine(endpoint: EndpointDescriptor) -> EndpointDescriptor {
        EndpointDescriptor {
            local: true,
            provider: ProviderId("local".to_owned()),
            ..endpoint
        }
    }

    fn id(id: &str) -> EndpointId {
        EndpointId(id.to_owned())
    }

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    fn preset(preset: RoutingPreset) -> RoutingPolicy {
        RoutingPolicy {
            preset,
            ..RoutingPolicy::default()
        }
    }

    /// Eight vertical seconds.
    fn wishes() -> Wishes {
        Wishes {
            frame_size: Some(Format::new(1080, 1920).unwrap()),
            duration: Some(Rational::whole(8)),
            ..Wishes::default()
        }
    }

    fn route(
        pin: Option<&str>,
        policy: &RoutingPolicy,
        endpoints: &[EndpointDescriptor],
    ) -> Result<Routed, RoutingError> {
        let circumstances = circumstances();
        let router = Router {
            policy,
            endpoints,
            circumstances: &circumstances,
        };
        router.route(T2V, pin.map(id).as_ref(), &wishes())
    }

    /// The ids of `endpoints` in the order `policy` ranks them.
    fn order(policy: RoutingPreset, endpoints: &[EndpointDescriptor]) -> Vec<String> {
        let candidates = endpoints
            .iter()
            .map(|endpoint| Candidate {
                endpoint,
                quote: endpoint.quote(&wishes()).unwrap(),
            })
            .collect();
        let ranked = ranked(policy, candidates).into_iter();
        ranked.map(|c| c.endpoint.id.0.clone()).collect()
    }

    /// Why `endpoint` alone is ruled out under `policy`, if it is.
    fn ruled_out(
        endpoint: &EndpointDescriptor,
        policy: &RoutingPolicy,
        machine: Machine,
        wishes: &Wishes,
    ) -> Option<RejectionReason> {
        let router = Router {
            policy,
            endpoints: std::slice::from_ref(endpoint),
            circumstances: &Circumstances {
                machine,
                ..circumstances()
            },
        };
        let mut rejected = router.rejected(T2V, wishes);
        assert!(rejected.len() <= 1, "{rejected:?}");
        let Rejection {
            endpoint: named,
            reason,
        } = rejected.pop()?;
        assert_eq!(named, endpoint.id);
        Some(reason)
    }

    fn reason(endpoint: &EndpointDescriptor, policy: &RoutingPolicy) -> Option<RejectionReason> {
        ruled_out(endpoint, policy, Machine::default(), &wishes())
    }

    #[test]
    fn an_endpoint_is_ruled_out_from_the_day_it_retires() {
        let policy = RoutingPolicy::default();
        let retiring = |day| EndpointDescriptor {
            retirement: Some(Retirement {
                on: Date::new(2026, 12, day).unwrap(),
                replacement: Some(id("next")),
            }),
            ..cloud("old", 0.5, 10, 30.0)
        };

        let retired = |day| RejectionReason::Retired {
            on: Date::new(2026, 12, day).unwrap(),
            replacement: Some(id("next")),
        };
        assert_eq!(reason(&retiring(22), &policy), Some(retired(22)));
        assert_eq!(reason(&retiring(23), &policy), Some(retired(23)));
        assert_eq!(reason(&retiring(24), &policy), None, "tomorrow");
        assert_eq!(
            retired(22).to_string(),
            "it retired on 2026-12-22, replaced by next"
        );
    }

    #[test]
    fn only_the_providers_a_policy_names_are_allowed_if_it_names_any() {
        let allowing = |providers: &[&str]| RoutingPolicy {
            allowed_providers: Some(
                providers
                    .iter()
                    .map(|p| ProviderId((*p).to_owned()))
                    .collect(),
            ),
            ..RoutingPolicy::default()
        };
        let fal = cloud("fal/a", 0.5, 10, 30.0);
        let not_allowed = Some(RejectionReason::ProviderNotAllowed {
            provider: ProviderId("fal".to_owned()),
        });

        assert_eq!(reason(&fal, &RoutingPolicy::default()), None);
        assert_eq!(reason(&fal, &allowing(&["local", "fal"])), None);
        assert_eq!(reason(&fal, &allowing(&["local"])), not_allowed);
        assert_eq!(reason(&fal, &allowing(&[])), not_allowed);
    }

    #[test]
    fn local_only_and_offline_rule_out_what_is_not_on_this_machine() {
        let within = |reach| RoutingPolicy {
            reach,
            ..RoutingPolicy::default()
        };
        let far = cloud("a", 0.5, 10, 30.0);
        let near = on_this_machine(far.clone());

        assert_eq!(reason(&far, &within(Reach::Any)), None);
        for reach in [Reach::LocalOnly, Reach::Offline] {
            let ended = Some(RejectionReason::OutOfReach { reach });
            assert_eq!(reason(&far, &within(reach)), ended);
            assert_eq!(reason(&near, &within(reach)), None);
        }
    }

    #[test]
    fn commercial_only_rules_out_what_is_not_known_to_be() {
        let restricted = || UsageTerms::Restricted {
            note: "No film or TV".to_owned(),
        };
        let with = |rights, terms| EndpointDescriptor {
            output_rights: rights,
            usage_terms: terms,
            ..cloud("a", 0.5, 10, 30.0)
        };
        let commercial_only = RoutingPolicy {
            commercial_only: true,
            ..RoutingPolicy::default()
        };
        let free = (Some(OutputRights::Commercial), Some(UsageTerms::Commercial));

        assert_eq!(reason(&with(free.0, free.1), &commercial_only), None);
        let mut said = Vec::new();
        for (rights, terms) in [
            (
                Some(OutputRights::NonCommercial),
                Some(UsageTerms::Commercial),
            ),
            (
                Some(OutputRights::Commercial),
                Some(UsageTerms::NonCommercial),
            ),
            (Some(OutputRights::Commercial), Some(restricted())),
            (None, Some(UsageTerms::Commercial)),
            (Some(OutputRights::Commercial), None),
            (None, None),
        ] {
            let endpoint = with(rights, terms.clone());
            assert_eq!(reason(&endpoint, &RoutingPolicy::default()), None);
            let why = reason(&endpoint, &commercial_only).unwrap();
            assert_eq!(why, RejectionReason::NotCommercial { rights, terms });
            said.push(why.to_string());
        }
        assert_eq!(
            said,
            [
                "its Model's licence allows no commercial use of the output",
                "its Provider's terms allow no commercial use",
                "its Provider restricts commercial use: No film or TV",
                "nobody has checked what its Model's licence allows",
                "nobody has checked what its Provider's terms allow",
                "nobody has checked what its Model's licence allows, and \
                 nobody has checked what its Provider's terms allow",
            ]
        );
    }

    #[test]
    fn a_request_past_a_limit_rules_the_endpoint_out_with_that_limit() {
        let mut hd = cloud("hd", 0.5, 10, 30.0);
        let resolution = |short| Resolution::new(short).unwrap();
        hd.limits.resolutions = vec![resolution(720)];
        let named = Wishes {
            resolution: ResolutionChoice::Named(resolution(1080)),
            ..wishes()
        };
        let policy = RoutingPolicy::default();

        let why = ruled_out(&hd, &policy, Machine::default(), &named);

        let unmet = LimitUnmet::Resolution {
            asked: resolution(1080),
            offered: vec![resolution(720)],
        };
        assert_eq!(why, Some(RejectionReason::LimitUnmet { unmet }));
        assert_eq!(reason(&hd, &policy), None, "any resolution will do");
    }

    #[test]
    fn a_local_endpoint_needs_one_of_its_devices_with_memory_enough() {
        const GIB: u64 = 1 << 30;
        let need = |tier, vram_bytes| DeviceNeed { tier, vram_bytes };
        let has = |tier, vram_bytes| Machine {
            devices: vec![
                ComputeDevice {
                    tier: DeviceTier::Cpu,
                    vram_bytes: None,
                },
                ComputeDevice { tier, vram_bytes },
            ],
        };
        let needing = |devices: &[DeviceNeed]| EndpointDescriptor {
            devices: devices.to_vec(),
            ..on_this_machine(cloud("image", 0.5, 0, 30.0))
        };
        let gpu_only = needing(&[
            need(DeviceTier::Metal, Some(12 * GIB)),
            need(DeviceTier::Cuda, Some(10 * GIB)),
        ]);
        let anywhere = needing(&[need(DeviceTier::Cpu, None), need(DeviceTier::CoreMl, None)]);
        let policy = RoutingPolicy::default();
        let fits = |endpoint: &EndpointDescriptor, machine: Machine| {
            let no_device = RejectionReason::NoDevice {
                needs: endpoint.devices.clone(),
                has: machine.devices.clone(),
            };
            match ruled_out(endpoint, &policy, machine, &wishes()) {
                None => true,
                Some(why) => {
                    assert_eq!(why, no_device);
                    false
                }
            }
        };

        assert!(fits(&gpu_only, has(DeviceTier::Cuda, Some(10 * GIB))));
        assert!(!fits(&gpu_only, has(DeviceTier::Metal, Some(10 * GIB))));
        assert!(
            !fits(&gpu_only, has(DeviceTier::Cuda, None)),
            "nobody can tell"
        );
        assert!(!fits(&gpu_only, Machine::default()));
        assert!(fits(&anywhere, Machine::default()));
        assert!(fits(&needing(&[]), Machine::default()));
        let elsewhere = EndpointDescriptor {
            local: false,
            ..gpu_only.clone()
        };
        assert!(fits(&elsewhere, Machine::default()), "not this machine's");
        let why = ruled_out(&gpu_only, &policy, Machine::default(), &wishes()).unwrap();
        assert_eq!(
            why.to_string(),
            "it needs Metal with 12.0 GiB or CUDA with 10.0 GiB, and this machine has CPU"
        );
    }

    #[test]
    fn a_job_estimated_above_the_cap_is_ruled_out_and_one_at_it_is_not() {
        let capped = |cap: &str| RoutingPolicy {
            per_job_cap: Some(usd(cap)),
            ..RoutingPolicy::default()
        };
        let dear = cloud("dear", 0.9, 80, 30.0);

        assert_eq!(reason(&dear, &capped("0.80")), None);
        let why = reason(&dear, &capped("0.79")).unwrap();

        let expected = RejectionReason::OverJobCap {
            estimate: Estimate::exactly(usd("0.80")),
            cap: usd("0.79"),
        };
        assert_eq!(why, expected);
        assert_eq!(
            why.to_string(),
            "its Job would cost $0.80, above the cap of $0.79"
        );
    }

    /// A minimum above the cap can only be exceeded; one below it may yet
    /// turn out to be within it.
    #[test]
    fn an_estimate_that_is_a_minimum_is_ruled_out_only_once_it_passes_the_cap() {
        let policy = RoutingPolicy {
            per_job_cap: Some(usd("0.10")),
            ..RoutingPolicy::default()
        };
        let circumstances = circumstances();
        let router = Router {
            policy: &policy,
            endpoints: &[],
            circumstances: &circumstances,
        };
        let at_least = |written: &str| Estimate {
            usd: usd(written),
            minimum: true,
        };

        assert_eq!(router.within_job_cap(at_least("0")), Ok(()));
        assert_eq!(router.within_job_cap(at_least("0.10")), Ok(()));
        let over = router.within_job_cap(at_least("0.11")).unwrap_err();
        assert_eq!(
            over.to_string(),
            "its Job would cost at least $0.11, above the cap of $0.10"
        );
    }

    #[test]
    fn an_endpoint_several_filters_rule_out_has_the_first_of_them() {
        let mut hopeless = cloud("a", 0.5, 80, 30.0);
        let policy = RoutingPolicy {
            reach: Reach::Offline,
            commercial_only: true,
            per_job_cap: Some(Usd::ZERO),
            ..RoutingPolicy::default()
        };
        let reach = Reach::Offline;
        assert_eq!(
            reason(&hopeless, &policy),
            Some(RejectionReason::OutOfReach { reach })
        );

        hopeless.retirement = Some(Retirement {
            on: TODAY,
            replacement: None,
        });

        let retired = RejectionReason::Retired {
            on: TODAY,
            replacement: None,
        };
        assert_eq!(reason(&hopeless, &policy), Some(retired));
    }

    #[test]
    fn each_preset_gives_the_order_it_is_named_for() {
        let endpoints = [
            on_this_machine(cloud("at-home", 0.4, 0, 240.0)),
            cloud("best", 0.95, 320, 120.0),
            cloud("cheap", 0.6, 20, 60.0),
            cloud("good", 0.9, 40, 60.0),
        ];

        assert_eq!(
            order(RoutingPreset::Quality, &endpoints),
            ["best", "good", "cheap", "at-home"]
        );
        assert_eq!(
            order(RoutingPreset::Balanced, &endpoints),
            ["good", "cheap", "best", "at-home"]
        );
        assert_eq!(
            order(RoutingPreset::Economy, &endpoints),
            ["at-home", "cheap", "good", "best"]
        );
        assert_eq!(
            order(RoutingPreset::Local, &endpoints),
            ["at-home", "good", "cheap", "best"]
        );
    }

    #[test]
    fn the_other_figures_decide_between_equals() {
        for preset in [
            RoutingPreset::Quality,
            RoutingPreset::Balanced,
            RoutingPreset::Economy,
            RoutingPreset::Local,
        ] {
            let cheaper = [cloud("a", 0.8, 41, 60.0), cloud("b", 0.8, 40, 60.0)];
            let faster = [cloud("a", 0.8, 40, 61.0), cloud("b", 0.8, 40, 60.0)];
            let better = [cloud("a", 0.8, 40, 60.0), cloud("b", 0.81, 40, 60.0)];
            for pair in [cheaper, faster, better] {
                assert_eq!(order(preset, &pair), ["b", "a"], "{preset:?}");
            }
        }
    }

    #[test]
    fn equals_are_ordered_by_id_whatever_order_they_are_registered_in() {
        let equals = ["c", "a", "b"].map(|id| cloud(id, 0.8, 40, 60.0));
        let nothing_said =
            ["c", "a", "b"].map(|id| EndpointDescriptor::new(id, "fal", "m", "1", &[T2V]));

        assert_eq!(order(RoutingPreset::Balanced, &equals), ["a", "b", "c"]);
        assert_eq!(
            order(RoutingPreset::Balanced, &nothing_said),
            ["a", "b", "c"]
        );
        let one = &equals[..1];
        assert_eq!(order(RoutingPreset::Balanced, one), ["c"]);
        assert_eq!(order(RoutingPreset::Balanced, &nothing_said[..1]), ["c"]);
    }

    #[test]
    fn an_endpoint_that_does_not_say_how_long_it_takes_counts_as_the_slowest() {
        let silent = EndpointDescriptor {
            typical_latency_secs: None,
            ..cloud("a", 0.8, 40, 0.0)
        };
        let not_a_number = cloud("b", 0.8, 40, f32::NAN);
        let endpoints = [
            silent,
            not_a_number,
            cloud("c", 0.8, 40, 90.0),
            cloud("d", 0.8, 40, 30.0),
        ];

        assert_eq!(
            order(RoutingPreset::Balanced, &endpoints),
            ["d", "a", "b", "c"]
        );
        assert_eq!(
            order(RoutingPreset::Balanced, &endpoints[..2]),
            ["a", "b"],
            "nobody says"
        );
    }

    #[test]
    fn a_price_nobody_can_work_out_yet_does_not_count_as_free() {
        let by_length = EndpointDescriptor {
            est_cost_usd: 0.8,
            price: Some(Price::new(usd("0.10"), PriceUnit::OutputSecond, TODAY)),
            ..cloud("a", 0.8, 0, 60.0)
        };
        let endpoints = [by_length, cloud("b", 0.8, 40, 60.0)];
        let circumstances = circumstances();
        let policy = preset(RoutingPreset::Economy);
        let router = Router {
            policy: &policy,
            endpoints: &endpoints,
            circumstances: &circumstances,
        };
        let of_unknown_length = Wishes {
            duration: None,
            ..wishes()
        };

        let routed = router.route(T2V, None, &of_unknown_length).unwrap();

        assert_eq!(routed.endpoint.id, id("b"));
    }

    #[test]
    fn an_endpoint_that_makes_the_shape_asked_for_comes_before_a_better_one_that_does_not() {
        let shaped = |endpoint, (width, height)| EndpointDescriptor {
            limits: Limits {
                aspects: vec![Aspect::new(width, height).unwrap()],
                ..Limits::default()
            },
            ..endpoint
        };
        let endpoints = [
            shaped(cloud("square", 0.95, 10, 10.0), (1, 1)),
            shaped(cloud("vertical", 0.5, 40, 60.0), (9, 16)),
        ];

        for preset in [RoutingPreset::Quality, RoutingPreset::Economy] {
            assert_eq!(order(preset, &endpoints), ["vertical", "square"]);
        }
    }

    #[test]
    fn a_choice_comes_with_its_quote_and_the_endpoints_ruled_out_by_id() {
        let retired = |name: &str| EndpointDescriptor {
            retirement: Some(Retirement {
                on: TODAY,
                replacement: None,
            }),
            ..cloud(name, 0.99, 1, 1.0)
        };
        let endpoints = [
            retired("z"),
            cloud("good", 0.9, 40, 60.0),
            endpoint("other", &[Capability::TextToImage]),
            retired("a"),
            cloud("worse", 0.2, 80, 60.0),
        ];

        let routed = route(None, &RoutingPolicy::default(), &endpoints).unwrap();

        assert_eq!(routed.endpoint.id, id("good"));
        assert_eq!(routed.quote.cost, Estimate::exactly(usd("0.40")));
        let ruled_out: Vec<_> = routed.rejected.iter().map(|r| &r.endpoint.0).collect();
        assert_eq!(ruled_out, ["a", "z"], "not those that rank lower");
    }

    #[test]
    fn without_an_eligible_endpoint_the_error_says_what_ruled_out_each() {
        let offline = RoutingPolicy {
            reach: Reach::Offline,
            ..RoutingPolicy::default()
        };
        let endpoints = [cloud("a", 0.9, 40, 60.0)];

        let refused = route(None, &offline, &endpoints);
        let unserved = route(None, &offline, &[endpoint("other", &[])]);

        let rejection = Rejection {
            endpoint: id("a"),
            reason: RejectionReason::OutOfReach {
                reach: Reach::Offline,
            },
        };
        assert_eq!(
            refused,
            Err(RoutingError::NoEligibleEndpoint(vec![rejection]))
        );
        assert_eq!(unserved, Err(RoutingError::NoEligibleEndpoint(Vec::new())));
    }

    #[test]
    fn a_pin_wins_over_the_policy_and_every_better_endpoint() {
        let endpoints = [
            cloud("pinned", 0.1, 500, 600.0),
            on_this_machine(cloud("a", 0.9, 0, 1.0)),
        ];
        let strict = RoutingPolicy {
            preset: RoutingPreset::Local,
            reach: Reach::LocalOnly,
            allowed_providers: Some(BTreeSet::new()),
            commercial_only: true,
            per_job_cap: Some(Usd::ZERO),
            ..RoutingPolicy::default()
        };

        let routed = route(Some("pinned"), &strict, &endpoints).unwrap();

        assert_eq!(routed.endpoint.id, id("pinned"));
        assert_eq!(routed.rejected, []);
    }

    #[test]
    fn a_pin_that_cannot_be_kept_is_an_error_even_if_another_is_eligible() {
        let mut short = cloud("short", 0.5, 10, 30.0);
        short.limits.durations = crate::fitting::Durations::OneOf(vec![Rational::whole(5)]);
        let endpoints = [endpoint("other", &[]), endpoint("t2v", &[T2V]), short];
        let refused = |pin| route(Some(pin), &RoutingPolicy::default(), &endpoints).unwrap_err();

        assert_eq!(
            refused("missing"),
            RoutingError::UnknownEndpoint(id("missing"))
        );
        assert_eq!(
            refused("other"),
            RoutingError::PinLacksCapability(id("other"))
        );
        let unmet = LimitUnmet::Duration {
            asked: Rational::whole(8),
            longest: Rational::whole(5),
        };
        assert_eq!(
            refused("short"),
            RoutingError::PinLimitUnmet(id("short"), unmet)
        );
    }

    #[test]
    fn a_policy_reads_back_from_its_wire_form_and_must_say_what_has_no_absence() {
        let policy = RoutingPolicy {
            preset: RoutingPreset::Economy,
            reach: Reach::LocalOnly,
            allowed_providers: Some([ProviderId("fal".to_owned())].into()),
            commercial_only: true,
            per_job_cap: Some(usd("0.50")),
            budget: Some(usd("20")),
            confirm_threshold: usd("2.50"),
        };

        let wire = serde_json::to_string(&policy).unwrap();

        assert_eq!(
            serde_json::from_str::<RoutingPolicy>(&wire).unwrap(),
            policy
        );
        // Left out, it would quietly turn a safeguard off.
        assert!(
            serde_json::from_str::<RoutingPolicy>(
                r#"{"preset":"balanced","reach":"any","confirm_threshold":"1.00"}"#
            )
            .is_err()
        );
    }
}
