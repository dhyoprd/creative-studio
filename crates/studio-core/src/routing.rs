//! Routing (ADR-0004): choosing, at compile time, the Endpoint that fulfils
//! a Node's Capability, and saying why each other one was ruled out.
//!
//! It is a pure function of the catalog, the project's [`RoutingPolicy`],
//! what the Node asks for and the [`Circumstances`], so the same graph is
//! routed the same way until one of them changes.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::KnownAccounts;
use crate::camera_fit::CameraForm;
use crate::compile::CompileWarning;
use crate::date::Date;
use crate::fitting::{LimitUnmet, Wishes};
use crate::graph::NodePin;
use crate::machine::{ComputeDevice, DeviceNeed, Machine, UnavailableTier};
use crate::money::Usd;
use crate::pricing::Estimate;
use crate::providers::{
    Capability, EndpointDescriptor, EndpointId, ModelId, OutputRights, ProviderId, Quote,
    UsageTerms,
};
use crate::weights::EndpointWeights;

/// How many days before an Endpoint retires a Node pinned to it is warned.
/// An Endpoint this near its end isn't taken into the catalog either. It
/// leaves a creator time to finish what they are making, or to try the
/// replacement. If the vendor gives shorter notice, the warning starts at
/// once.
const RETIRES_SOON_DAYS: u32 = 90;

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
    /// The Providers that take a Provider Key and have none that is known to be
    /// of use.
    pub without_key: BTreeMap<ProviderId, KeyGap>,
    /// The local Endpoints whose weights the store keeps, and whether they are
    /// there.
    pub weights: Vec<EndpointWeights>,
    /// Whether this engine downloads weights for a Job.
    pub downloads_weights: bool,
    /// What is known of the accounts that the Provider Keys are for.
    pub accounts: KnownAccounts,
}

/// Those of `weights` that belong to `endpoints` offering `capability`.
pub(crate) fn weights_for(
    weights: &[EndpointWeights],
    capability: Capability,
    endpoints: &[EndpointDescriptor],
) -> Vec<EndpointWeights> {
    let offering = endpoints.iter().filter(|e| e.offers(capability));
    offering
        .filter_map(|endpoint| weights.iter().find(|w| w.endpoint == endpoint.id))
        .cloned()
        .collect()
}

/// Why a Provider that takes a Provider Key has none to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyGap {
    /// None is set.
    Missing,
    /// The store that would have it can't be used, for `reason`.
    Unavailable { reason: String },
    /// The Provider didn't accept it when it was last checked.
    Rejected,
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
    /// Its Provider takes a Provider Key, and none is set.
    #[error("the Provider {} has no key", provider.0)]
    KeyMissing { provider: ProviderId },
    /// Its Provider takes a Provider Key, and the store that would have it
    /// can't be used, for `reason`.
    #[error("the key of the Provider {} can't be used: {reason}", provider.0)]
    KeyUnavailable {
        provider: ProviderId,
        reason: String,
    },
    /// Its Provider takes a Provider Key, and rejected the one that is set when
    /// it was last checked.
    #[error("the Provider {} rejected its key", provider.0)]
    KeyRejected { provider: ProviderId },
    /// What the Node asks for goes past one of its limits.
    #[error("{unmet}")]
    LimitUnmet { unmet: LimitUnmet },
    /// It runs on this machine, which has none of the devices it `needs`.
    #[error(
        "it needs {}, and this machine has {}{}",
        any_of(needs),
        all_of(has),
        without(unavailable)
    )]
    NoDevice {
        needs: Vec<DeviceNeed>,
        has: Vec<ComputeDevice>,
        /// Why the machine has no device at all of a tier among `needs`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unavailable: Vec<UnavailableTier>,
    },
    /// It runs on this machine, whose store lacks its weights of `size` bytes.
    /// They won't be downloaded for a Job, because of `why`.
    #[error("its weights are not downloaded, and {why}")]
    WeightsMissing { size: u64, why: NoDownload },
    /// Its Job is estimated to cost more than the policy's per-Job cap.
    #[error("its Job would cost {estimate}, above the cap of ${cap}")]
    OverJobCap { estimate: Estimate, cap: Usd },
}

/// An Endpoint that offers the Capability a Node asks for, as something to
/// pin that Node to, given all it asks for now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EndpointChoice {
    pub endpoint: EndpointDescriptor,
    /// What the Node's Job would cost there. `None` if what the Node asks for
    /// goes past its limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Estimate>,
    /// The rules of the Routing Policy that rule it out for a Node that isn't
    /// pinned to it, and that a pin would win over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub against: Vec<RejectionReason>,
    /// Every reason why it can't take the Node's Job, pin or no pin. A pin to
    /// it works if there is none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ruled_out: Vec<RejectionReason>,
}

/// A Model that offers the Capability a Node asks for, as something to pin
/// that Node to, given all it asks for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelChoice {
    pub model: ModelId,
    /// The Endpoint a pin to the Model would choose now. `None` if none of
    /// the Model's can take the Node's Job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<EndpointId>,
}

impl RejectionReason {
    /// What the user can do about the Endpoint that Routing chose, once this
    /// rules it out.
    pub(crate) fn way_out(&self) -> &'static str {
        match self.yields_to_a_pin() {
            true => "Pin it to that one to use it all the same, or to another",
            false => "Pin it to another",
        }
    }

    /// Whether a pin wins over it: it says what the project would rather
    /// have, not what is possible.
    fn yields_to_a_pin(&self) -> bool {
        match self {
            RejectionReason::ProviderNotAllowed { .. }
            | RejectionReason::NotCommercial { .. }
            | RejectionReason::OverJobCap { .. } => true,
            RejectionReason::OutOfReach { reach } => *reach != Reach::Offline,
            RejectionReason::Retired { .. }
            | RejectionReason::KeyMissing { .. }
            | RejectionReason::KeyUnavailable { .. }
            | RejectionReason::KeyRejected { .. }
            | RejectionReason::LimitUnmet { .. }
            | RejectionReason::NoDevice { .. }
            | RejectionReason::WeightsMissing { .. } => false,
        }
    }
}

/// Why weights that are missing aren't downloaded for a Job.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NoDownload {
    /// The policy's `reach` is offline.
    #[error(
        "the project is offline: download them first, on the Models page or with \
         `studio-app models pull`"
    )]
    Offline,
    /// It is a headless engine that wasn't told it may.
    #[error(
        "this engine downloads none for a Job: get them with `studio-app models pull`, or start \
         it with `--allow-model-downloads`"
    )]
    NotAllowedHere,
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

fn without(tiers: &[UnavailableTier]) -> String {
    let why =
        |lacks: &UnavailableTier| format!("; {} isn't available: {}", lacks.tier, lacks.reason);
    tiers.iter().map(why).collect()
}

/// Why no Endpoint could be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoutingError {
    /// The pin names no registered Endpoint.
    UnknownEndpoint(EndpointId),
    /// The pinned Endpoint doesn't offer the Capability.
    PinLacksCapability(EndpointId),
    /// The pinned Endpoint can't be used, for a reason no pin wins over.
    PinRuledOut(EndpointId, RejectionReason),
    /// Every Endpoint of the pinned Model that offers the Capability was
    /// ruled out, or there is none, and no other Model is allowed.
    PinnedModelRuledOut(ModelId, Vec<Rejection>),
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
    /// What its author should know of the choice, other than how the request
    /// was fitted.
    pub(crate) warnings: Vec<CompileWarning>,
    /// The Endpoints ruled out, by id. A pin that was kept leaves only those
    /// it covers.
    pub(crate) rejected: Vec<Rejection>,
}

/// An Endpoint no filter ruled out.
struct Candidate<'a> {
    endpoint: &'a EndpointDescriptor,
    quote: Quote,
    /// The filters that would have, had the Node's pin not won over them.
    overridden: Vec<RejectionReason>,
}

/// Where a Job may go once the Endpoint chosen for it has failed.
pub(crate) struct StandIns<'a> {
    /// Those no filter rules out, best first.
    pub(crate) ranked: Vec<(&'a EndpointDescriptor, Quote)>,
    /// Those one did, by id.
    pub(crate) rejected: Vec<Rejection>,
}

/// Chooses among `endpoints` by one project's policy.
#[derive(Clone, Copy)]
pub(crate) struct Router<'a> {
    pub(crate) policy: &'a RoutingPolicy,
    pub(crate) endpoints: &'a [EndpointDescriptor],
    pub(crate) circumstances: &'a Circumstances,
}

impl<'a> Router<'a> {
    /// The Endpoint that fulfils `capability` as `wishes` ask: the best of
    /// those no filter rules out, among those `pin` covers if there is one.
    /// If it covers a Model none of whose Endpoints is eligible, and
    /// `allow_other_models` says so, the best of the others.
    pub(crate) fn route(
        &self,
        capability: Capability,
        pin: Option<&NodePin>,
        allow_other_models: bool,
        wishes: &Wishes,
    ) -> Result<Routed, RoutingError> {
        let model = match pin {
            Some(NodePin::Endpoint(pin)) => return self.pinned(capability, pin, wishes),
            Some(NodePin::Model { model }) => Some(model),
            None => None,
        };
        let covered = |endpoint: &EndpointDescriptor| model == Some(&endpoint.model);
        let (eligible, mut rejected) = self.sort_out(capability, wishes, covered);
        let (own, others): (Vec<_>, Vec<_>) = eligible
            .into_iter()
            .partition(|candidate| covered(candidate.endpoint));
        if let Some(best) = self.best(own) {
            rejected.retain(|r| self.endpoint(&r.endpoint).is_some_and(covered));
            return Ok(self.keep_pin(best, rejected, capability, wishes));
        }
        if let (Some(model), false) = (model, allow_other_models) {
            rejected.retain(|r| self.endpoint(&r.endpoint).is_some_and(covered));
            return Err(RoutingError::PinnedModelRuledOut(model.clone(), rejected));
        }
        let Some(Candidate {
            endpoint, quote, ..
        }) = self.best(others)
        else {
            return Err(RoutingError::NoEligibleEndpoint(rejected));
        };
        let stands_in = model.map(|model| CompileWarning::OtherModel {
            pinned: model.clone(),
        });
        Ok(Routed {
            endpoint: endpoint.clone(),
            warnings: stands_in
                .into_iter()
                .chain(self.first_download(endpoint))
                .chain(doubt(endpoint, &quote))
                .collect(),
            quote,
            rejected,
        })
    }

    /// The Endpoints that offer `capability` but are ruled out for `wishes`,
    /// by id.
    pub(crate) fn rejected(&self, capability: Capability, wishes: &Wishes) -> Vec<Rejection> {
        self.sort_out(capability, wishes, |_| false).1
    }

    /// What a Node that asks for `capability` as `wishes` say may be pinned
    /// to: the Endpoints that offer it and their Models, each by id.
    pub(crate) fn choices(
        &self,
        capability: Capability,
        wishes: &Wishes,
    ) -> (Vec<EndpointChoice>, Vec<ModelChoice>) {
        let offering = self.endpoints.iter().filter(|e| e.offers(capability));
        let mut endpoints: Vec<EndpointChoice> = offering
            .map(|endpoint| {
                let (quote, reasons) = self.appraise(endpoint, wishes);
                let (against, ruled_out) = reasons
                    .into_iter()
                    .partition(RejectionReason::yields_to_a_pin);
                EndpointChoice {
                    endpoint: endpoint.clone(),
                    cost: quote.map(|quote| quote.cost),
                    against,
                    ruled_out,
                }
            })
            .collect();
        endpoints.sort_by(|a, b| a.endpoint.id.cmp(&b.endpoint.id));
        let models: BTreeSet<&ModelId> = endpoints.iter().map(|e| &e.endpoint.model).collect();
        let models = models.into_iter().map(|model| {
            let pin = NodePin::Model {
                model: model.clone(),
            };
            let routed = self.route(capability, Some(&pin), false, wishes);
            ModelChoice {
                model: model.clone(),
                endpoint: routed.ok().map(|routed| routed.endpoint.id),
            }
        });
        let models = models.collect();
        (endpoints, models)
    }

    /// The Endpoints that could take a Job for `capability` now that another
    /// has failed it, those of `model` before all others and none that
    /// `is_done` with. No pin wins over a rule here.
    pub(crate) fn stand_ins(
        &self,
        capability: Capability,
        wishes: &Wishes,
        model: &ModelId,
        is_done: impl Fn(&EndpointId) -> bool,
    ) -> StandIns<'a> {
        let (mut eligible, mut rejected) = self.sort_out(capability, wishes, |_| false);
        eligible.retain(|candidate| !is_done(&candidate.endpoint.id));
        rejected.retain(|rejection| !is_done(&rejection.endpoint));
        let (own, others): (Vec<_>, Vec<_>) = eligible
            .into_iter()
            .partition(|candidate| candidate.endpoint.model == *model);
        let ranked = [own, others]
            .into_iter()
            .flat_map(|candidates| self.ranked(candidates));
        StandIns {
            ranked: ranked.map(|c| (c.endpoint, c.quote)).collect(),
            rejected,
        }
    }

    fn pinned(
        &self,
        capability: Capability,
        pin: &EndpointId,
        wishes: &Wishes,
    ) -> Result<Routed, RoutingError> {
        let endpoint = self
            .endpoint(pin)
            .ok_or_else(|| RoutingError::UnknownEndpoint(pin.clone()))?;
        if !endpoint.offers(capability) {
            return Err(RoutingError::PinLacksCapability(pin.clone()));
        }
        let candidate = self
            .judge(endpoint, wishes, true)
            .map_err(|reason| RoutingError::PinRuledOut(pin.clone(), reason))?;
        Ok(self.keep_pin(candidate, Vec::new(), capability, wishes))
    }

    /// The Endpoint `chosen` before, as `wishes` ask by now, or what rules it out
    /// for them. What yields to a pin doesn't if it is `accepted`. Warnings were
    /// given when it was chosen.
    pub(crate) fn hold(
        &self,
        chosen: &EndpointDescriptor,
        accepted: bool,
        wishes: &Wishes,
    ) -> Result<Routed, RejectionReason> {
        let Candidate { quote, .. } = self.judge(chosen, wishes, accepted)?;
        Ok(Routed {
            endpoint: chosen.clone(),
            quote,
            warnings: Vec::new(),
            rejected: Vec::new(),
        })
    }

    /// The choice of `candidate`, which a pin covers, with a warning for each
    /// rule of the policy it goes against and for its coming end.
    fn keep_pin(
        &self,
        candidate: Candidate<'_>,
        rejected: Vec<Rejection>,
        capability: Capability,
        wishes: &Wishes,
    ) -> Routed {
        let Candidate {
            endpoint,
            quote,
            overridden,
        } = candidate;
        let mut warnings: Vec<CompileWarning> = overridden
            .into_iter()
            .map(|rule| CompileWarning::PinAgainstPolicy { rule })
            .collect();
        let without_pin = self.best(self.sort_out(capability, wishes, |_| false).0);
        if let Some(better) = without_pin
            && better.endpoint.id != endpoint.id
        {
            warnings.push(CompileWarning::PinAgainstScore {
                best: better.endpoint.id.clone(),
                cost: better.quote.cost,
            });
        }
        if let Some(retirement) = &endpoint.retirement
            && self.circumstances.today.days_until(retirement.on) <= RETIRES_SOON_DAYS
        {
            warnings.push(CompileWarning::PinRetiresSoon {
                on: retirement.on,
                replacement: retirement.replacement.clone(),
            });
        }
        warnings.extend(self.first_download(endpoint));
        warnings.extend(doubt(endpoint, &quote));
        Routed {
            endpoint: endpoint.clone(),
            quote,
            warnings,
            rejected,
        }
    }

    /// The size of the weights of `endpoint`, if they have to come first.
    fn missing_weights(&self, endpoint: &EndpointDescriptor) -> Option<u64> {
        let mut weights = self.circumstances.weights.iter();
        let of_it = weights.find(|weights| weights.endpoint == endpoint.id)?;
        (!of_it.downloaded).then_some(of_it.size)
    }

    fn first_download(&self, endpoint: &EndpointDescriptor) -> Option<CompileWarning> {
        let size = self.missing_weights(endpoint)?;
        Some(CompileWarning::FirstDownload { size })
    }

    fn endpoint(&self, id: &EndpointId) -> Option<&'a EndpointDescriptor> {
        self.endpoints.iter().find(|endpoint| endpoint.id == *id)
    }

    fn best<'c>(&self, candidates: Vec<Candidate<'c>>) -> Option<Candidate<'c>> {
        self.ranked(candidates).into_iter().next()
    }

    /// The candidates, best first, as [`ranked`] has them, but for the builds
    /// of one Model for this machine (ADR-0023): of those the largest comes
    /// first, in the place of the best of them, whatever they score. A smaller
    /// one makes less of the same Model, and is there for where a larger one
    /// doesn't fit or runs out of memory.
    fn ranked<'c>(&self, candidates: Vec<Candidate<'c>>) -> Vec<Candidate<'c>> {
        let mut ranked = ranked(self.policy.preset, candidates);
        // What a rule of the policy or the shape says counts for more.
        let builds = |a: &Candidate<'_>, b: &Candidate<'_>| {
            a.endpoint.local
                && b.endpoint.local
                && a.endpoint.model == b.endpoint.model
                && a.overridden.len() == b.overridden.len()
                && a.makes_a_wider_shape() == b.makes_a_wider_shape()
                && a.camera_rank() == b.camera_rank()
        };
        for first in 0..ranked.len() {
            let size = |at: &usize| (self.build_size(ranked[*at].endpoint), Reverse(*at));
            let of_one = (first..ranked.len()).filter(|&at| builds(&ranked[first], &ranked[at]));
            if let Some(largest) = of_one.max_by_key(size) {
                ranked.swap(first, largest);
            }
        }
        ranked
    }

    /// How large a build of a Model for this machine is: the bytes of its
    /// weights.
    fn build_size(&self, endpoint: &EndpointDescriptor) -> u64 {
        let mut weights = self.circumstances.weights.iter();
        let of_it = weights.find(|weights| weights.endpoint == endpoint.id);
        of_it.map_or(0, |weights| weights.size)
    }

    /// The Endpoints that offer `capability`: those that can take it, and
    /// those that can't, by id. A pin covers those that are `covered`.
    fn sort_out(
        &self,
        capability: Capability,
        wishes: &Wishes,
        covered: impl Fn(&EndpointDescriptor) -> bool,
    ) -> (Vec<Candidate<'a>>, Vec<Rejection>) {
        let (mut eligible, mut rejected) = (Vec::new(), Vec::new());
        for endpoint in self.endpoints.iter().filter(|e| e.offers(capability)) {
            match self.judge(endpoint, wishes, covered(endpoint)) {
                Ok(candidate) => eligible.push(candidate),
                Err(reason) => rejected.push(Rejection {
                    endpoint: endpoint.id.clone(),
                    reason,
                }),
            }
        }
        rejected.sort_by(|a, b| a.endpoint.cmp(&b.endpoint));
        (eligible, rejected)
    }

    /// Whether `endpoint` can take what `wishes` ask. If a pin covers it, the
    /// filters that yield to one rule nothing out, and the candidate says
    /// which they were.
    fn judge<'e>(
        &self,
        endpoint: &'e EndpointDescriptor,
        wishes: &Wishes,
        pinned: bool,
    ) -> Result<Candidate<'e>, RejectionReason> {
        let (quote, reasons) = self.appraise(endpoint, wishes);
        let yields = |reason: &RejectionReason| pinned && reason.yields_to_a_pin();
        match (quote, reasons.iter().find(|reason| !yields(reason))) {
            (Some(quote), None) => Ok(Candidate {
                endpoint,
                quote,
                overridden: reasons,
            }),
            (_, Some(first)) => Err(first.clone()),
            (None, None) => unreachable!("without a quote a limit is unmet, which never yields"),
        }
    }

    /// Asks each hard filter in turn, and returns every one that rules
    /// `endpoint` out, in that order, and what its Job costs if its limits
    /// allow one. A new filter is a variant of [`RejectionReason`], a function
    /// below and a line here, in the same order. What it needs to know of the
    /// moment goes in [`Circumstances`].
    fn appraise(
        &self,
        endpoint: &EndpointDescriptor,
        wishes: &Wishes,
    ) -> (Option<Quote>, Vec<RejectionReason>) {
        let quote = endpoint
            .quote(wishes)
            .map_err(|unmet| RejectionReason::LimitUnmet { unmet });
        let (quote, unmet) = match quote {
            Ok(quote) => (Some(quote), Ok(())),
            Err(unmet) => (None, Err(unmet)),
        };
        let cost = quote.as_ref().map(|quote| quote.cost);
        let answers = [
            self.not_retired(endpoint),
            self.provider_allowed(endpoint),
            self.within_reach(endpoint),
            self.rights_allowed(endpoint),
            self.has_key(endpoint),
            unmet,
            self.fits_machine(endpoint),
            self.can_have_weights(endpoint),
            cost.map_or(Ok(()), |cost| self.within_job_cap(cost)),
        ];
        (quote, answers.into_iter().filter_map(Result::err).collect())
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

    /// An Endpoint on this machine needs no key, whoever's Model it runs.
    fn has_key(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        let provider = endpoint.provider.clone();
        match self.circumstances.without_key.get(&provider) {
            Some(KeyGap::Missing) if !endpoint.local => {
                Err(RejectionReason::KeyMissing { provider })
            }
            Some(KeyGap::Unavailable { reason }) if !endpoint.local => {
                Err(RejectionReason::KeyUnavailable {
                    provider,
                    reason: reason.clone(),
                })
            }
            Some(KeyGap::Rejected) if !endpoint.local => {
                Err(RejectionReason::KeyRejected { provider })
            }
            _ => Ok(()),
        }
    }

    fn fits_machine(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        let machine = &self.circumstances.machine;
        if !endpoint.local || machine.meets_any(&endpoint.devices) {
            return Ok(());
        }
        Err(RejectionReason::NoDevice {
            needs: endpoint.devices.clone(),
            has: machine.devices.clone(),
            unavailable: machine.lacks(&endpoint.devices),
        })
    }

    /// Being local only rules no download out: that is about where Jobs go.
    /// Being offline does.
    fn can_have_weights(&self, endpoint: &EndpointDescriptor) -> Result<(), RejectionReason> {
        let Some(size) = self.missing_weights(endpoint) else {
            return Ok(());
        };
        let why = if self.policy.reach == Reach::Offline {
            NoDownload::Offline
        } else if !self.circumstances.downloads_weights {
            NoDownload::NotAllowedHere
        } else {
            return Ok(());
        };
        Err(RejectionReason::WeightsMissing { size, why })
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

/// Whether what a Job on `endpoint` costs is in doubt, by its `quote`.
fn doubt(endpoint: &EndpointDescriptor, quote: &Quote) -> Option<CompileWarning> {
    let known = quote.cost.usd;
    Some(CompileWarning::PriceInDoubt {
        provider: endpoint.provider.clone(),
        known,
        listed: endpoint.price.as_ref()?.doubted(known)?,
    })
}

/// The candidates, best first.
///
/// Those that a pin carried past the fewest rules of the policy come first;
/// without a pin, nothing was. Then, with the *Local* preset, those on this
/// machine. Next, those that make the shape asked for come before those that
/// make a wider one (ADR-0032). Then the higher score, and last the lower id.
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
            candidate.overridden.len(),
            preset == RoutingPreset::Local && !candidate.endpoint.local,
            candidate.makes_a_wider_shape(),
            candidate.camera_rank(),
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

    /// Lower the closer it follows the camera, and 0 for all of them if there
    /// is none to follow.
    fn camera_rank(&self) -> u8 {
        let form = self.quote.fitted.camera.as_ref();
        form.map_or(0, CameraForm::rank)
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
            takes_seed: true,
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
            accounts: Default::default(),
            today: TODAY,
            machine: Machine::default(),
            without_key: BTreeMap::new(),
            weights: Vec::new(),
            downloads_weights: true,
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
        let pin = pin.map(|pin| NodePin::Endpoint(id(pin)));
        router.route(T2V, pin.as_ref(), false, &wishes())
    }

    /// Routes a Node pinned to the Model `pin`.
    fn route_model(
        pin: &str,
        allow_other_models: bool,
        policy: &RoutingPolicy,
        endpoints: &[EndpointDescriptor],
    ) -> Result<Routed, RoutingError> {
        let circumstances = circumstances();
        let router = Router {
            policy,
            endpoints,
            circumstances: &circumstances,
        };
        let pin = NodePin::Model { model: model(pin) };
        router.route(T2V, Some(&pin), allow_other_models, &wishes())
    }

    fn model(id: &str) -> ModelId {
        ModelId(id.to_owned())
    }

    /// The ids of `endpoints` in the order `policy` ranks them.
    fn order(policy: RoutingPreset, endpoints: &[EndpointDescriptor]) -> Vec<String> {
        let candidates = endpoints
            .iter()
            .map(|endpoint| Candidate {
                endpoint,
                quote: endpoint.quote(&wishes()).unwrap(),
                overridden: Vec::new(),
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
            unavailable: Vec::new(),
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
                unavailable: Vec::new(),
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
    fn an_endpoint_without_its_device_says_why_the_machine_lacks_it() {
        let lacks = |tier, reason: &str| UnavailableTier {
            tier,
            reason: reason.to_owned(),
        };
        let cuda = lacks(DeviceTier::Cuda, "this build leaves it out");
        let machine = Machine {
            unavailable: vec![lacks(DeviceTier::Metal, "that takes a Mac"), cuda.clone()],
            ..Machine::default()
        };
        let needs = vec![DeviceNeed {
            tier: DeviceTier::Cuda,
            vram_bytes: None,
        }];
        let gpu_only = EndpointDescriptor {
            devices: needs.clone(),
            ..on_this_machine(cloud("image", 0.5, 0, 30.0))
        };
        let has = machine.devices.clone();

        let why = ruled_out(&gpu_only, &RoutingPolicy::default(), machine, &wishes()).unwrap();

        assert_eq!(
            why.to_string(),
            "it needs CUDA, and this machine has CPU; CUDA isn't available: this build leaves it out"
        );
        let unavailable = vec![cuda];
        assert_eq!(
            why,
            RejectionReason::NoDevice {
                needs,
                has,
                unavailable
            },
            "nothing about the tiers it doesn't need"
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

        let routed = router.route(T2V, None, false, &of_unknown_length).unwrap();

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
    fn the_shape_then_how_an_endpoint_follows_the_camera_then_the_score_decides() {
        use crate::camera::CameraPath;
        use crate::camera_fit::{CameraFit, CameraWish};
        use crate::camera_moves::{CameraMove, MoveDirection};
        let takes = |form, endpoint: EndpointDescriptor| EndpointDescriptor {
            limits: Limits {
                camera: form,
                ..endpoint.limits.clone()
            },
            ..endpoint
        };
        let named = CameraForm::Moves {
            named: MoveDirection::ALL.to_vec(),
            several: true,
        };
        let mut wide = takes(CameraForm::Path { lens: true }, cloud("wide", 0.9, 1, 1.0));
        wide.limits.aspects = vec![Aspect::new(16, 9).unwrap()];
        // The worse it follows the camera, the better it is otherwise.
        let endpoints = [
            takes(CameraForm::Words, cloud("words", 0.9, 1, 1.0)),
            takes(named, cloud("moves", 0.6, 50, 9.0)),
            takes(
                CameraForm::Path { lens: false },
                cloud("path", 0.3, 90, 99.0),
            ),
            wide,
        ];
        let order = |camera: Option<CameraPath>| -> Vec<String> {
            let wishes = Wishes {
                camera: camera.map(|path| CameraWish {
                    path,
                    fit: CameraFit::Any,
                    opens_on_an_image: true,
                }),
                ..wishes()
            };
            let policy = RoutingPolicy::default();
            let circumstances = circumstances();
            let router = Router {
                policy: &policy,
                endpoints: &endpoints,
                circumstances: &circumstances,
            };
            let ranked = router.ranked(router.sort_out(T2V, &wishes, |_| false).0);
            let ids = ranked.into_iter().map(|c| c.endpoint.id.0.clone());
            ids.collect()
        };

        let dolly = CameraMove {
            direction: MoveDirection::DollyIn,
            amount: crate::camera::Millionths::new(2.0).unwrap(),
            start: Rational::ZERO,
            end: Rational::whole(2),
        };
        let moving = CameraPath::default().with_moves(&[dolly]).unwrap();
        assert_eq!(order(Some(moving)), ["path", "moves", "words", "wide"]);
        let by_score = ["words", "moves", "path", "wide"];
        assert_eq!(order(None), by_score);
        assert_eq!(order(Some(CameraPath::default())), by_score, "it rests");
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

    fn retiring(endpoint: EndpointDescriptor, on: Date) -> EndpointDescriptor {
        EndpointDescriptor {
            retirement: Some(Retirement {
                on,
                replacement: Some(id("next")),
            }),
            ..endpoint
        }
    }

    /// The policy each rule a pin wins over comes from, and that rule as it
    /// rules out an Endpoint of `fal`'s whose Job costs $0.80.
    fn preferences() -> [(RoutingPolicy, RejectionReason); 4] {
        let policy = RoutingPolicy::default;
        let reach = Reach::LocalOnly;
        let cap = usd("0.50");
        [
            (
                RoutingPolicy {
                    allowed_providers: Some(BTreeSet::new()),
                    ..policy()
                },
                RejectionReason::ProviderNotAllowed {
                    provider: ProviderId("fal".to_owned()),
                },
            ),
            (
                RoutingPolicy { reach, ..policy() },
                RejectionReason::OutOfReach { reach },
            ),
            (
                RoutingPolicy {
                    commercial_only: true,
                    ..policy()
                },
                RejectionReason::NotCommercial {
                    rights: None,
                    terms: None,
                },
            ),
            (
                RoutingPolicy {
                    per_job_cap: Some(cap),
                    ..policy()
                },
                RejectionReason::OverJobCap {
                    estimate: Estimate::exactly(usd("0.80")),
                    cap,
                },
            ),
        ]
    }

    #[test]
    fn a_pin_wins_over_each_preference_of_the_policy_with_a_warning() {
        let endpoints = [cloud("pinned", 0.1, 80, 600.0)];
        for (policy, rule) in preferences() {
            assert_eq!(
                route(None, &policy, &endpoints),
                Err(RoutingError::NoEligibleEndpoint(vec![Rejection {
                    endpoint: id("pinned"),
                    reason: rule.clone(),
                }])),
                "without a pin"
            );
            let warned = [CompileWarning::PinAgainstPolicy { rule }];

            for routed in [
                route(Some("pinned"), &policy, &endpoints).unwrap(),
                route_model("pinned", false, &policy, &endpoints).unwrap(),
            ] {
                assert_eq!(routed.endpoint.id, id("pinned"));
                assert_eq!(routed.warnings, warned);
                assert_eq!(routed.rejected, []);
            }
        }
    }

    #[test]
    fn a_pin_that_goes_against_several_rules_is_warned_of_each() {
        let strict = RoutingPolicy {
            preset: RoutingPreset::Local,
            reach: Reach::LocalOnly,
            allowed_providers: Some(BTreeSet::new()),
            commercial_only: true,
            per_job_cap: Some(usd("0.50")),
            ..RoutingPolicy::default()
        };

        let routed = route(Some("pinned"), &strict, &[cloud("pinned", 0.1, 80, 600.0)]).unwrap();

        let rules = preferences().map(|(_, rule)| CompileWarning::PinAgainstPolicy { rule });
        assert_eq!(routed.warnings, rules);
        assert_eq!(
            routed.warnings[3].to_string(),
            "the pin goes against the Routing Policy: \
             its Job would cost $0.80, above the cap of $0.50"
        );
    }

    #[test]
    fn a_pin_wins_over_the_score_and_says_what_would_be_chosen_without_it() {
        let endpoints = [cloud("a", 0.1, 500, 600.0), cloud("b", 0.9, 40, 1.0)];
        let policy = RoutingPolicy::default();

        let against = route(Some("a"), &policy, &endpoints).unwrap();
        let with = route(Some("b"), &policy, &endpoints).unwrap();
        let model = route_model("a", false, &policy, &endpoints).unwrap();

        let warning = CompileWarning::PinAgainstScore {
            best: id("b"),
            cost: Estimate::exactly(usd("0.40")),
        };
        assert_eq!(against.endpoint.id, id("a"));
        assert_eq!(against.warnings, [warning]);
        assert_eq!(model.warnings, against.warnings);
        assert_eq!(with.warnings, [], "it is Routing's choice too");
    }

    /// Why the pinned Endpoint `pinned` can't be used, although another is
    /// eligible, by either kind of pin.
    fn refused(
        pinned: EndpointDescriptor,
        policy: &RoutingPolicy,
        circumstances: &Circumstances,
    ) -> RejectionReason {
        let other = EndpointDescriptor {
            provider: ProviderId("keyless".to_owned()),
            ..on_this_machine(cloud("other", 0.9, 0, 1.0))
        };
        let router = Router {
            policy,
            endpoints: &[pinned.clone(), other],
            circumstances,
        };
        let route = |pin| router.route(T2V, Some(&pin), false, &wishes());
        let (exact, model) = (
            route(NodePin::Endpoint(pinned.id.clone())),
            route(NodePin::Model {
                model: pinned.model.clone(),
            }),
        );
        let Err(RoutingError::PinRuledOut(endpoint, reason)) = exact else {
            panic!("expected PinRuledOut, got {exact:?}");
        };
        assert_eq!(endpoint, pinned.id);
        let rejection = Rejection {
            endpoint: pinned.id,
            reason: reason.clone(),
        };
        let ruled_out = RoutingError::PinnedModelRuledOut(pinned.model, vec![rejection]);
        assert_eq!(model, Err(ruled_out));
        reason
    }

    #[test]
    fn a_pin_does_not_get_past_what_is_impossible() {
        let any = RoutingPolicy::default();
        let offline = RoutingPolicy {
            reach: Reach::Offline,
            // A preference that comes first hides nothing.
            allowed_providers: Some(BTreeSet::new()),
            ..RoutingPolicy::default()
        };
        let now = circumstances();
        let fal = || cloud("pinned", 0.5, 10, 30.0);
        let provider = || ProviderId("fal".to_owned());

        let retired = RejectionReason::Retired {
            on: TODAY,
            replacement: Some(id("next")),
        };
        assert_eq!(refused(retiring(fal(), TODAY), &any, &now), retired);

        let reach = Reach::Offline;
        let out_of_reach = RejectionReason::OutOfReach { reach };
        assert_eq!(refused(fal(), &offline, &now), out_of_reach);

        let without = |gap| Circumstances {
            without_key: [(provider(), gap)].into(),
            ..circumstances()
        };
        let missing = RejectionReason::KeyMissing {
            provider: provider(),
        };
        assert_eq!(refused(fal(), &any, &without(KeyGap::Missing)), missing);
        let reason = "unlock it".to_owned();
        let locked = KeyGap::Unavailable {
            reason: reason.clone(),
        };
        assert_eq!(
            refused(fal(), &any, &without(locked)),
            RejectionReason::KeyUnavailable {
                provider: provider(),
                reason,
            }
        );

        let mut short = fal();
        short.limits.durations = crate::fitting::Durations::OneOf(vec![Rational::whole(5)]);
        let unmet = LimitUnmet::Duration {
            asked: Rational::whole(8),
            longest: Rational::whole(5),
        };
        assert_eq!(
            refused(short, &any, &now),
            RejectionReason::LimitUnmet { unmet }
        );

        let needs = vec![DeviceNeed {
            tier: DeviceTier::Cuda,
            vram_bytes: None,
        }];
        let gpu_only = EndpointDescriptor {
            devices: needs.clone(),
            ..on_this_machine(fal())
        };
        let has = Machine::default().devices;
        assert_eq!(
            refused(gpu_only, &any, &now),
            RejectionReason::NoDevice {
                needs,
                has,
                unavailable: Vec::new()
            }
        );
    }

    /// The Endpoints of `Z` for `machine`, of `gib` each, and Routing's
    /// `answer` about them: three builds on this machine that score the better
    /// the smaller they are, and one in the cloud.
    fn among_builds<T>(gib: u64, preset: RoutingPreset, answer: impl Fn(&Router<'_>) -> T) -> T {
        let need = |gib: u64| DeviceNeed {
            tier: DeviceTier::Metal,
            vram_bytes: Some(gib << 30),
        };
        let build = |id: &str, quality, gib| EndpointDescriptor {
            model: model("z"),
            devices: vec![need(gib)],
            ..on_this_machine(cloud(id, quality, 0, 300.0 * (1.0 - quality)))
        };
        // Neither by id nor by score nor as listed is the largest the first.
        let endpoints = [
            build("b-half", 0.5, 10),
            build("c-full", 0.1, 15),
            build("a-quarter", 0.9, 6),
            EndpointDescriptor {
                model: model("z"),
                ..cloud("cloud", 0.2, 1, 10.0)
            },
        ];
        let sizes = [("a-quarter", 6), ("b-half", 11), ("c-full", 33)];
        let circumstances = Circumstances {
            machine: Machine {
                devices: vec![ComputeDevice {
                    tier: DeviceTier::Metal,
                    vram_bytes: Some(gib << 30),
                }],
                unavailable: Vec::new(),
            },
            weights: sizes
                .map(|(build, size)| EndpointWeights {
                    endpoint: id(build),
                    size: size << 30,
                    downloaded: build == "a-quarter",
                })
                .into(),
            ..circumstances()
        };
        answer(&Router {
            policy: &RoutingPolicy {
                preset,
                ..RoutingPolicy::default()
            },
            endpoints: &endpoints,
            circumstances: &circumstances,
        })
    }

    const PRESETS: [RoutingPreset; 4] = [
        RoutingPreset::Quality,
        RoutingPreset::Balanced,
        RoutingPreset::Economy,
        RoutingPreset::Local,
    ];

    /// Not even its quality, its speed or weights that are there already make
    /// a smaller build win.
    #[test]
    fn the_largest_build_that_fits_is_chosen_and_each_other_says_why_not() {
        for preset in PRESETS {
            for (gib, chosen, too_large) in [
                (16, "c-full", vec![]),
                (12, "b-half", vec!["c-full"]),
                (8, "a-quarter", vec!["b-half", "c-full"]),
            ] {
                let routed = among_builds(gib, preset, |router| {
                    router.route(T2V, None, false, &wishes()).unwrap()
                });
                assert_eq!(routed.endpoint.id, id(chosen), "{preset:?} with {gib} GiB");
                let ruled_out: Vec<_> = routed.rejected.iter().map(|r| &*r.endpoint.0).collect();
                assert_eq!(ruled_out, too_large);
                for rejection in &routed.rejected {
                    let reason = &rejection.reason;
                    assert!(matches!(reason, RejectionReason::NoDevice { .. }));
                    assert!(reason.to_string().contains(&format!("{gib}.0 GiB")));
                }
            }
        }
    }

    #[test]
    fn the_next_smaller_build_stands_in_for_one_that_failed() {
        let stand_ins = |done: &[&str]| {
            among_builds(16, RoutingPreset::Economy, |router| {
                let is_done = |id: &EndpointId| done.contains(&&*id.0);
                let ranked = router
                    .stand_ins(T2V, &wishes(), &model("z"), is_done)
                    .ranked;
                let ids = ranked.iter().map(|(endpoint, _)| endpoint.id.0.clone());
                ids.collect::<Vec<_>>()
            })
        };
        assert_eq!(stand_ins(&["c-full"]), ["b-half", "a-quarter", "cloud"]);
        assert_eq!(stand_ins(&["c-full", "b-half"]), ["a-quarter", "cloud"]);
    }

    /// The builds only change places among themselves: another Model that
    /// scores better than any of them still comes first.
    #[test]
    fn how_large_a_build_is_says_nothing_about_other_models() {
        let local = |id: &str, model_id: &str, quality| EndpointDescriptor {
            model: model(model_id),
            ..on_this_machine(cloud(id, quality, 0, 30.0))
        };
        let endpoints = [
            local("large", "z", 0.1),
            local("small", "z", 0.5),
            local("other", "o", 0.4),
            local("best", "p", 0.9),
        ];
        let sizes = [("large", 9), ("small", 5), ("other", 7), ("best", 1)];
        let circumstances = Circumstances {
            weights: sizes
                .map(|(build, size)| EndpointWeights {
                    endpoint: id(build),
                    size,
                    downloaded: true,
                })
                .into(),
            ..circumstances()
        };
        let router = Router {
            policy: &RoutingPolicy::default(),
            endpoints: &endpoints,
            circumstances: &circumstances,
        };
        let stand_ins = router.stand_ins(T2V, &wishes(), &model("none"), |_| false);
        let ranked = stand_ins.ranked.iter().map(|(e, _)| &*e.id.0);
        assert_eq!(
            ranked.collect::<Vec<_>>(),
            ["best", "large", "other", "small"]
        );
    }

    #[test]
    fn missing_weights_are_downloaded_unless_the_project_is_offline_or_the_engine_may_not() {
        let model = || on_this_machine(cloud("pinned", 0.5, 0, 30.0));
        let with = |downloaded, downloads_weights| Circumstances {
            weights: vec![EndpointWeights {
                endpoint: id("pinned"),
                size: 99_000_000,
                downloaded,
            }],
            downloads_weights,
            ..circumstances()
        };
        let reaching = |reach| RoutingPolicy {
            reach,
            ..RoutingPolicy::default()
        };
        let (any, local) = (reaching(Reach::Any), reaching(Reach::LocalOnly));
        let offline = reaching(Reach::Offline);
        let warnings = |policy: &RoutingPolicy, circumstances: &Circumstances| {
            let router = Router {
                policy,
                endpoints: &[model()],
                circumstances,
            };
            let pin = NodePin::Endpoint(id("pinned"));
            let [unpinned, pinned] =
                [None, Some(&pin)].map(|pin| router.route(T2V, pin, false, &wishes()).unwrap());
            assert_eq!(unpinned.warnings, pinned.warnings);
            pinned.warnings
        };
        let first = [CompileWarning::FirstDownload { size: 99_000_000 }];

        assert_eq!(warnings(&any, &with(false, true)), first);
        assert_eq!(warnings(&local, &with(false, true)), first);
        for policy in [&any, &local, &offline] {
            assert_eq!(warnings(policy, &with(true, false)), []);
        }

        let missing = |why| RejectionReason::WeightsMissing {
            size: 99_000_000,
            why,
        };
        for may in [true, false] {
            let refused = refused(model(), &offline, &with(false, may));
            assert_eq!(refused, missing(NoDownload::Offline));
        }
        let refused = refused(model(), &any, &with(false, false));
        assert_eq!(refused, missing(NoDownload::NotAllowedHere));
        let said = refused.to_string();
        assert!(said.contains("--allow-model-downloads"), "{said}");
    }

    #[test]
    fn an_endpoint_whose_provider_has_no_key_is_ruled_out_unless_it_is_local() {
        let without = |gap| Circumstances {
            without_key: [(ProviderId("fal".to_owned()), gap)].into(),
            ..circumstances()
        };
        let far = cloud("far", 0.9, 10, 30.0);
        let near = EndpointDescriptor {
            local: true,
            ..cloud("near", 0.5, 10, 30.0)
        };
        let elsewhere = EndpointDescriptor {
            provider: ProviderId("elsewhere".to_owned()),
            ..cloud("other", 0.5, 10, 30.0)
        };
        let policy = RoutingPolicy::default();
        let said = |gap| {
            let circumstances = without(gap);
            let router = Router {
                policy: &policy,
                endpoints: &[far.clone(), near.clone(), elsewhere.clone()],
                circumstances: &circumstances,
            };
            let rejected = router.rejected(T2V, &wishes());
            let said: Vec<_> = rejected.iter().map(ToString::to_string).collect();
            said
        };

        assert_eq!(said(KeyGap::Missing), ["far: the Provider fal has no key"]);
        let reason = "unlock it".to_owned();
        assert_eq!(
            said(KeyGap::Unavailable { reason }),
            ["far: the key of the Provider fal can't be used: unlock it"]
        );
    }

    #[test]
    fn a_pin_that_names_nothing_that_can_do_it_is_an_error() {
        let endpoints = [endpoint("other", &[]), endpoint("t2v", &[T2V])];
        let policy = RoutingPolicy::default();
        let refused = |pin| route(Some(pin), &policy, &endpoints).unwrap_err();

        assert_eq!(
            refused("missing"),
            RoutingError::UnknownEndpoint(id("missing"))
        );
        assert_eq!(
            refused("other"),
            RoutingError::PinLacksCapability(id("other"))
        );
        assert_eq!(
            route_model("missing", false, &policy, &endpoints),
            Err(RoutingError::PinnedModelRuledOut(
                model("missing"),
                Vec::new()
            ))
        );
    }

    #[test]
    fn a_pin_to_an_endpoint_that_retires_soon_is_warned_of_the_date() {
        let policy = RoutingPolicy::default();
        let warned = |on: Date| {
            let endpoints = [retiring(cloud("old", 0.5, 10, 30.0), on)];
            let by_endpoint = route(Some("old"), &policy, &endpoints).unwrap().warnings;
            let by_model = route_model("old", false, &policy, &endpoints).unwrap();
            assert_eq!(by_model.warnings, by_endpoint);
            assert_eq!(
                route(None, &policy, &endpoints).unwrap().warnings,
                [],
                "Routing moves on by itself"
            );
            by_endpoint
        };
        let soon = |on| CompileWarning::PinRetiresSoon {
            on,
            replacement: Some(id("next")),
        };
        // 90 and 91 days from today.
        let [last, first] = [(3, 23), (3, 24)].map(|(m, d)| Date::new(2027, m, d).unwrap());
        assert_eq!(TODAY.days_until(last), RETIRES_SOON_DAYS);

        assert_eq!(warned(first), []);
        assert_eq!(warned(last), [soon(last)]);
        let tomorrow = Date::new(2026, 12, 24).unwrap();
        assert_eq!(warned(tomorrow), [soon(tomorrow)]);
        assert_eq!(
            soon(tomorrow).to_string(),
            "the pinned Endpoint retires on 2026-12-24, replaced by next"
        );
    }

    /// `endpoint` as another Endpoint of the Model `of`.
    fn of_model(of: &str, endpoint: EndpointDescriptor) -> EndpointDescriptor {
        EndpointDescriptor {
            model: model(of),
            ..endpoint
        }
    }

    #[test]
    fn a_pin_to_a_model_takes_the_best_of_its_endpoints() {
        let endpoints = [
            of_model("wan", cloud("dear", 0.5, 80, 30.0)),
            cloud("better", 0.99, 1, 1.0),
            of_model("wan", cloud("cheap", 0.5, 20, 30.0)),
        ];

        let routed = route_model("wan", true, &RoutingPolicy::default(), &endpoints).unwrap();

        assert_eq!(routed.endpoint.id, id("cheap"));
    }

    #[test]
    fn a_pin_to_a_model_goes_against_as_few_rules_as_it_can() {
        let endpoints = [
            of_model("wan", cloud("a-dear", 0.9, 80, 30.0)),
            of_model("wan", cloud("fair", 0.1, 40, 90.0)),
            of_model("wan", on_this_machine(cloud("near", 0.1, 60, 900.0))),
        ];
        let chosen = |policy: RoutingPolicy| {
            let routed = route_model("wan", false, &policy, &endpoints).unwrap();
            let rules = routed.warnings.iter();
            let broken = rules.filter(|w| matches!(w, CompileWarning::PinAgainstPolicy { .. }));
            (routed.endpoint.id.0.clone(), broken.count())
        };
        let quality = || preset(RoutingPreset::Quality);
        let capped = |cap| RoutingPolicy {
            per_job_cap: Some(usd(cap)),
            ..quality()
        };

        assert_eq!(chosen(quality()), ("a-dear".to_owned(), 0));
        assert_eq!(chosen(capped("0.50")), ("fair".to_owned(), 0));
        let near_and_cheap = RoutingPolicy {
            reach: Reach::LocalOnly,
            ..capped("0.50")
        };
        assert_eq!(chosen(near_and_cheap.clone()).1, 1, "two break one each");
        let nearer = RoutingPolicy {
            per_job_cap: Some(usd("0.30")),
            ..near_and_cheap
        };
        assert_eq!(chosen(nearer), ("near".to_owned(), 1));
    }

    #[test]
    fn another_model_stands_in_only_if_allowed_and_only_once_none_of_the_pinned_is_eligible() {
        let gone = |name: &str| of_model("wan", retiring(cloud(name, 0.9, 1, 1.0), TODAY));
        let others = [cloud("capped", 0.95, 80, 1.0), cloud("fair", 0.5, 40, 30.0)];
        let [capped, fair] = others.clone();
        let policy = RoutingPolicy {
            per_job_cap: Some(usd("0.50")),
            ..RoutingPolicy::default()
        };
        let none_left = [gone("wan-1"), capped.clone(), fair.clone(), gone("wan-2")];
        let named = |rejected: &[Rejection]| {
            let ids = rejected.iter().map(|r| r.endpoint.0.clone());
            ids.collect::<Vec<_>>()
        };

        let stood_in = route_model("wan", true, &policy, &none_left).unwrap();
        assert_eq!(stood_in.endpoint.id, id("fair"), "the policy holds for it");
        let pinned = model("wan");
        assert_eq!(stood_in.warnings, [CompileWarning::OtherModel { pinned }]);
        assert_eq!(named(&stood_in.rejected), ["capped", "wan-1", "wan-2"]);

        match route_model("wan", false, &policy, &none_left) {
            Err(RoutingError::PinnedModelRuledOut(pinned, rejected)) => {
                assert_eq!(pinned, model("wan"));
                assert_eq!(named(&rejected), ["wan-1", "wan-2"]);
            }
            other => panic!("expected PinnedModelRuledOut, got {other:?}"),
        }

        let one_left = [
            gone("wan-1"),
            capped.clone(),
            fair,
            of_model("wan", cloud("wan-2", 0.1, 80, 900.0)),
        ];
        let kept = route_model("wan", true, &policy, &one_left).unwrap();
        assert_eq!(kept.endpoint.id, id("wan-2"), "even against the policy");
        assert_eq!(named(&kept.rejected), ["wan-1"], "of the pinned Model");

        match route_model("wan", true, &policy, &[gone("wan-1"), capped]) {
            Err(RoutingError::NoEligibleEndpoint(rejected)) => {
                assert_eq!(named(&rejected), ["capped", "wan-1"]);
            }
            other => panic!("expected NoEligibleEndpoint, got {other:?}"),
        }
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
