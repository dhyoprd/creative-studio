//! Fallback: where a Job goes once the Endpoint compiled for it has failed in
//! a way that says nothing about the request. The Execution DAG stays as it
//! was compiled (ADR-0004). What really ran is a [`Fallback`], beside the
//! result wherever that is kept: in the ledger, the cache and the Take.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::acceptance::{RunNeed, in_words};
use crate::camera_fit::CameraForm;
use crate::character_lock;
use crate::character_lock::CharacterWish;
use crate::compile::{CacheKey, DagNode, resolve_fitted};
use crate::consents::Consent;
use crate::error::over_budget;
use crate::exec::{ExecError, Values};
use crate::fitting::{Fitted, Wishes, count, short_side};
use crate::graph::{NodeId, NodePin, ParamValue};
use crate::jobs::{FailureKind, JobFailure};
use crate::ledger::Spend;
use crate::live_jobs::LiveJob;
use crate::made_with::MadeWith;
use crate::model::Format;
use crate::money::Usd;
use crate::pricing::{Estimate, Extent};
use crate::providers::{
    Capability, EndpointDescriptor, EndpointId, ModelId, ProviderRegistry, Quote,
};
use crate::routing::{Circumstances, Rejection, RejectionReason, Router};
use crate::speech::{FittedVoice, SpeechWish};
use crate::writer::WriterClient;

/// How many Endpoints a Node tries in one Run, the compiled one included, so
/// that an outage of all of them ends soon. Each has had its own retries by
/// then.
const MAX_TRIES: usize = 3;

/// How a Job came to run on another Endpoint than the one compiled for its
/// Node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fallback {
    /// The Endpoint Routing chose at compile.
    pub chosen: EndpointId,
    /// The one the Job went to instead.
    pub ran_on: EndpointId,
    /// The Model of `ran_on`, if it isn't that of `chosen`. Only a Node that
    /// allows other Models gets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_model: Option<ModelId>,
    /// The Endpoints that failed before, in order.
    pub tried: Vec<FailedTry>,
    /// What `ran_on` was asked for otherwise than compile resolved it for
    /// `chosen`, because their limits differ. It is still what the graph asks
    /// for, by the rules compile fits every request by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<ChangedParam>,
    /// The form in which `ran_on` took the camera, if it follows one less
    /// closely than `chosen` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraForm>,
    /// How many images of each of the Node's Characters `ran_on` was sent, in
    /// order, if it takes fewer than `chosen`. It is always the first ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<u32>>,
    /// How many sounds of the Node's Voice `ran_on` was sent, if it takes fewer
    /// than `chosen`. It is always the first ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_references: Option<u32>,
}

/// An Endpoint that failed a Node's Job, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FailedTry {
    pub endpoint: EndpointId,
    pub error: JobFailure,
}

impl fmt::Display for FailedTry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.endpoint, self.error)
    }
}

/// A resolved param that is another for the Endpoint a Job fell back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangedParam {
    /// Such as [`DURATION_PARAM`](crate::DURATION_PARAM).
    pub param: String,
    /// As compiled. `None` if it was not named to the chosen Endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled: Option<ParamValue>,
    /// As asked of the one that ran. `None` if it was not named to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<ParamValue>,
}

/// A Node behind a Take whose Job fell back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeFallback {
    pub node: NodeId,
    pub fallback: Fallback,
}

/// An Endpoint that a Node's failed Job could have gone to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MissedFallback {
    pub endpoint: EndpointId,
    /// What its Job would have cost, where that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Estimate>,
    pub why: WhyMissed,
}

impl fmt::Display for MissedFallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.why {
            WhyMissed::RuledOut { reason } => write!(f, "{}: {reason}", self.endpoint),
            why => write!(f, "{}, but {why}", self.endpoint),
        }
    }
}

/// Why a Node's failed Job did not go to an Endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum WhyMissed {
    /// A filter of Routing ruled it out. No pin wins over one here: nobody
    /// was warned of it.
    RuledOut { reason: RejectionReason },
    /// The Run was not accepted for it. It would newly cost `new_cost` by now,
    /// and needs all of `needs` agreed to.
    NeedsAcceptance {
        new_cost: Estimate,
        needs: Vec<RunNeed>,
    },
    /// It would pass the project's budget.
    OverBudget {
        budget: Usd,
        spent: Spend,
        new_cost: Estimate,
    },
    /// It is of another Model, which the Node doesn't allow.
    OtherModel { model: ModelId },
    /// It makes at most `made`, which is less than both the `asked` size and
    /// what the chosen Endpoint was to make.
    LessThanAsked { asked: Format, made: Format },
    /// It makes another size or length, and `node`, which has a Job made from
    /// this result, was compiled and costed for the one it was to have.
    OtherExtent { node: NodeId },
}

impl fmt::Display for WhyMissed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WhyMissed::RuledOut { reason } => reason.fmt(f),
            WhyMissed::NeedsAcceptance { new_cost, needs } => write!(
                f,
                "nobody agreed to that: {}. Run it again to agree to it",
                in_words(*new_cost, needs)
            ),
            WhyMissed::OverBudget {
                budget,
                spent,
                new_cost,
            } => f.write_str(&over_budget(*budget, spent, *new_cost)),
            WhyMissed::OtherModel { model } => write!(
                f,
                "it is of another Model, {}, which the Node doesn't allow",
                model.0
            ),
            WhyMissed::LessThanAsked { asked, made } => {
                let size = |of: &Format| format!("{}×{}", of.width(), of.height());
                let (made, asked) = (size(made), size(asked));
                write!(
                    f,
                    "it makes at most {made}, less than the {asked} asked for"
                )
            }
            WhyMissed::OtherExtent { node } => write!(
                f,
                "it makes another size or length than Node {node} was compiled to work from"
            ),
        }
    }
}

/// The fallbacks behind a result, its own and those of what it was made
/// from, each by the key of the Node whose Job fell back. A key says what a
/// Node was asked to make, and this which Endpoint that came from.
pub(crate) type Fallbacks = BTreeMap<CacheKey, Fallback>;

/// A Node's outputs, and the fallbacks behind them.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct NodeOutputs {
    pub(crate) values: Values,
    pub(crate) fallbacks: Fallbacks,
    /// What the Node's own Job was made with, if it had one.
    pub(crate) made_with: Option<Box<MadeWith>>,
}

/// Why a Node has no outputs, and where else its Job was tried or could have
/// gone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodeFailure {
    pub(crate) error: ExecError,
    pub(crate) tried: Vec<FailedTry>,
    pub(crate) missed: Vec<MissedFallback>,
}

impl From<ExecError> for NodeFailure {
    fn from(error: ExecError) -> NodeFailure {
        NodeFailure {
            error,
            tried: Vec::new(),
            missed: Vec::new(),
        }
    }
}

/// Why a Job has no result, for its Node and for what becomes of that.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JobError {
    pub(crate) error: ExecError,
    pub(crate) cause: Cause,
}

/// What a failed Job says about other Endpoints.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Cause {
    /// Nothing, or that they wouldn't help.
    Other,
    /// They may well do it.
    Outage(Box<Outage>),
    /// The Job was not submitted, for a reason that may not hold for them.
    Barred(Box<WhyMissed>),
}

impl From<ExecError> for JobError {
    fn from(error: ExecError) -> JobError {
        let cause = Cause::Other;
        JobError { error, cause }
    }
}

impl JobError {
    /// `error`, if it is that a Job failed on `endpoint`, which is on this
    /// machine if `local`, and is over for certain. It cost `billed`.
    pub(crate) fn ended(
        error: ExecError,
        failure: &JobFailure,
        endpoint: &EndpointId,
        local: bool,
        billed: Estimate,
    ) -> JobError {
        if !is_outage(failure.kind, local) {
            return error.into();
        }
        let failed = FailedTry {
            endpoint: endpoint.clone(),
            error: failure.clone(),
        };
        JobError {
            error,
            cause: Cause::Outage(Box::new(Outage { failed, billed })),
        }
    }

    /// The same for a Run that only joined the Job, which another submitted
    /// and pays for.
    pub(crate) fn joined(mut self) -> JobError {
        if let Cause::Outage(outage) = &mut self.cause {
            outage.billed = Estimate::default();
        }
        self
    }
}

/// A Job that is over for certain, and that failed in a way that says nothing
/// about its request: another Endpoint may well do it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outage {
    pub(crate) failed: FailedTry,
    /// What it cost the Run that submitted it, as far as anybody knows.
    pub(crate) billed: Estimate,
}

/// Whether a failure of `kind`, on this machine if `local`, says nothing about
/// the request. A device's memory is only this machine's concern. A key that
/// was not accepted, an account without credit or a Model that isn't downloaded
/// is for the user to see to: spending elsewhere would hide it.
fn is_outage(kind: Option<FailureKind>, local: bool) -> bool {
    match kind {
        Some(FailureKind::Unavailable | FailureKind::Overloaded) => true,
        Some(FailureKind::OutOfMemory) => local,
        Some(
            FailureKind::RefusedContent
            | FailureKind::InvalidRequest
            | FailureKind::BadKey
            | FailureKind::NoCredit
            | FailureKind::Expired
            | FailureKind::NotDownloaded,
        )
        | None => false,
    }
}

/// What a Node of a Run asked Routing for, to ask it again.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ask {
    pub(crate) key: CacheKey,
    pub(crate) capability: Capability,
    pub(crate) pin: Option<NodePin>,
    pub(crate) allow_other_models: bool,
    pub(crate) wishes: Wishes,
    /// How large and long what it makes was compiled to be.
    pub(crate) made: Extent,
    /// The first Node whose Job is as large or as long as what this one
    /// makes, so was costed for `made`. One that goes by the picture counts
    /// before one that goes by the length alone.
    pub(crate) feeds: Option<Fed>,
}

/// A Node whose Job goes by how large or long what it is fed is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fed {
    pub(crate) node: NodeId,
    /// Whether it goes by the picture too, and not by the length alone.
    pub(crate) by_picture: bool,
}

impl Fed {
    /// Whether it could as well be fed `other` as the `one` it was compiled
    /// for.
    fn takes_either(self, one: Extent, other: Extent) -> bool {
        match self.by_picture {
            true => is_alike(one, other),
            false => one.duration == other.duration,
        }
    }
}

impl Ask {
    /// Whether the Node takes a result made as `fallback` says. A key says
    /// nothing of pins, so a Node may find a result that another made, or
    /// that it made itself before it was pinned.
    fn takes(&self, fallback: &Fallback) -> bool {
        match self.pin {
            Some(NodePin::Endpoint(_)) => false,
            _ => fallback.other_model.is_none() || self.allow_other_models,
        }
    }
}

/// What each Node of a DAG that has an Endpoint asked Routing for.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Asks(pub(crate) BTreeMap<NodeId, Ask>);

impl Asks {
    /// Whether every Node takes the `fallbacks` behind a result. Without
    /// this, one that was pinned after an outage would be handed what the
    /// other Endpoint made for as long as that is cached, and so would the
    /// Nodes after it.
    pub(crate) fn take(&self, fallbacks: &Fallbacks) -> bool {
        fallbacks.iter().all(|(key, fallback)| {
            let mut made = self.0.values().filter(|ask| ask.key == *key);
            made.all(|ask| ask.takes(fallback))
        })
    }
}

/// What a fallback needs of the engine at the moment it happens.
pub(crate) trait Host: Send + Sync {
    /// What Routing goes by now. `None` if the engine is gone.
    fn circumstances(&self) -> Option<Circumstances>;

    /// Remembers what the user agreed to.
    fn remember(&self, given: &Consent);
}

/// What finds the Nodes of one Run another Endpoint.
pub(crate) struct Standby {
    pub(crate) asks: Asks,
    pub(crate) providers: Arc<ProviderRegistry>,
    pub(crate) writer: WriterClient,
    pub(crate) host: Arc<dyn Host>,
}

/// What is known of a Job's outputs besides their values.
type Made = (Fallbacks, Option<Box<MadeWith>>);

/// One go at running a Node, on one Endpoint, and what its Job came to: the
/// executor in between only knows of values and errors.
pub(crate) struct Attempt {
    /// Those behind what the Node works from, and its own if this isn't on
    /// the compiled Endpoint.
    pub(crate) fallbacks: Fallbacks,
    /// What the Node's failed Jobs cost the Run so far.
    pub(crate) paid: Estimate,
    /// The Job that was already making the Node's outputs when its execution
    /// began, such as one resumed after a restart.
    pub(crate) live: Option<Arc<LiveJob>>,
    came_to: Mutex<Option<Result<Made, Cause>>>,
}

impl Attempt {
    pub(crate) fn new(fallbacks: Fallbacks, paid: Estimate, live: Option<Arc<LiveJob>>) -> Attempt {
        Attempt {
            fallbacks,
            paid,
            live,
            came_to: Mutex::default(),
        }
    }

    /// Notes how the Job ended, and passes on what the executor is to know.
    pub(crate) fn note(&self, result: Result<NodeOutputs, JobError>) -> Result<Values, ExecError> {
        let (came_to, result) = match result {
            Ok(outputs) => (
                Ok((outputs.fallbacks, outputs.made_with)),
                Ok(outputs.values),
            ),
            Err(failed) => (Err(failed.cause), Err(failed.error)),
        };
        *self.came_to() = Some(came_to);
        result
    }

    /// Notes that no Job was submitted, for a reason that may not hold for
    /// other Endpoints.
    pub(crate) fn bar(&self, why: WhyMissed) {
        *self.came_to() = Some(Err(Cause::Barred(Box::new(why))));
    }

    /// The Node's outputs, now that its executor put out `values`.
    pub(crate) fn made(self, values: Values) -> NodeOutputs {
        let came_to = self.came_to().take();
        let (fallbacks, made_with) = match came_to {
            // Those of the Job, which may be one that was joined.
            Some(Ok(made)) => made,
            _ => (self.fallbacks, None),
        };
        NodeOutputs {
            values,
            fallbacks,
            made_with,
        }
    }

    /// Why the Node failed, now that its executor did.
    pub(crate) fn cause(self) -> Cause {
        match self.came_to().take() {
            Some(Err(cause)) => cause,
            _ => Cause::Other,
        }
    }

    fn came_to(&self) -> MutexGuard<'_, Option<Result<Made, Cause>>> {
        // Every update is a single store.
        self.came_to.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One Node's way from Endpoint to Endpoint in one Run.
pub(crate) struct Tries<'a> {
    node: &'a DagNode,
    standby: Option<&'a Standby>,
    tried: Vec<FailedTry>,
    /// The Endpoints that would have done, but that the Run may not use.
    barred: Vec<MissedFallback>,
    /// What the failed Jobs of this Run cost.
    paid: Estimate,
}

/// Where a Node's Job goes next: the Node as that Endpoint is asked for it,
/// under the key it was compiled with.
pub(crate) struct StandIn {
    pub(crate) node: DagNode,
    /// `None` if it is the compiled Endpoint after all.
    pub(crate) fallback: Option<Fallback>,
}

impl<'a> Tries<'a> {
    pub(crate) fn new(node: &'a DagNode, standby: Option<&'a Standby>) -> Tries<'a> {
        Tries {
            node,
            standby,
            tried: Vec::new(),
            barred: Vec::new(),
            paid: Estimate::default(),
        }
    }

    /// What the Jobs that failed so far cost this Run.
    pub(crate) fn paid(&self) -> Estimate {
        self.paid
    }

    pub(crate) fn failed(&mut self, outage: Outage) {
        self.tried.push(outage.failed);
        self.paid = self.paid + outage.billed;
    }

    /// The Run may not use the Endpoint of `stand_in`.
    pub(crate) fn barred(&mut self, stand_in: &DagNode, why: WhyMissed) {
        if let Some(endpoint) = &stand_in.endpoint {
            self.barred.push(MissedFallback {
                endpoint: endpoint.id.clone(),
                cost: stand_in.cost,
                why,
            });
        }
    }

    /// The next Endpoint to try, or those that might have done but don't.
    pub(crate) fn next(&self) -> Result<Box<StandIn>, Vec<MissedFallback>> {
        let (Some(standby), Some(chosen)) = (self.standby, &self.node.endpoint) else {
            return Err(Vec::new());
        };
        let Some(ask) = standby.asks.0.get(&self.node.id) else {
            return Err(Vec::new());
        };
        if self.tried.len() >= MAX_TRIES || matches!(ask.pin, Some(NodePin::Endpoint(_))) {
            return Err(self.barred.clone());
        }
        let is_done = |id: &EndpointId| {
            self.tried.iter().any(|tried| tried.endpoint == *id)
                || self.barred.iter().any(|barred| barred.endpoint == *id)
        };
        if !is_done(&chosen.id) {
            // What failed was a Job this Run had only joined.
            return Ok(Box::new(StandIn {
                node: self.node.clone(),
                fallback: None,
            }));
        }
        // As it stands now: this is a new choice, which nobody was shown.
        let policy = standby.writer.routing_policy().ok();
        let (Some(policy), Some(circumstances)) = (policy, standby.host.circumstances()) else {
            return Err(self.barred.clone());
        };
        let endpoints = standby.providers.endpoints();
        let router = Router {
            policy: &policy,
            endpoints: &endpoints,
            circumstances: &circumstances,
        };
        let model = match &ask.pin {
            Some(NodePin::Model { model }) => model,
            _ => &chosen.model,
        };
        let stand_ins = router.stand_ins(ask.capability, &ask.wishes, model, is_done);
        let mut missed = self.barred.clone();
        for (endpoint, quote) in stand_ins.ranked {
            let Some(why) = unfit(ask, model, endpoint, &quote) else {
                return Ok(Box::new(self.stand_in(ask, chosen, endpoint, &quote)));
            };
            missed.push(MissedFallback {
                endpoint: endpoint.id.clone(),
                cost: Some(quote.cost),
                why,
            });
        }
        let is_wanted = |rejection: &Rejection| {
            let mut found = endpoints.iter().filter(|e| e.id == rejection.endpoint);
            ask.allow_other_models || found.any(|endpoint| endpoint.model == *model)
        };
        let ruled_out = stand_ins.rejected.into_iter().filter(is_wanted);
        missed.extend(ruled_out.map(|rejection| MissedFallback {
            endpoint: rejection.endpoint,
            cost: None,
            why: WhyMissed::RuledOut {
                reason: rejection.reason,
            },
        }));
        Err(missed)
    }

    /// The Node as `endpoint` is asked for it, for `quote`.
    fn stand_in(
        &self,
        ask: &Ask,
        chosen: &EndpointDescriptor,
        endpoint: &EndpointDescriptor,
        quote: &Quote,
    ) -> StandIn {
        let mut node = self.node.clone();
        resolve_fitted(&quote.fitted, &mut node.params);
        let fallback = Fallback {
            chosen: chosen.id.clone(),
            ran_on: endpoint.id.clone(),
            other_model: (endpoint.model != chosen.model).then(|| endpoint.model.clone()),
            tried: self.tried.clone(),
            changed: changed(&self.node.params, &node.params),
            camera: lesser(self.node.camera.as_ref(), quote.fitted.camera.as_ref()),
            references: fewer(&ask.wishes.characters, &quote.fitted.references),
            voice_references: fewer_sounds(ask.wishes.speech.as_ref(), &quote.fitted),
        };
        if let (Some(voice), Some(fitted)) = (&mut node.voice, &quote.fitted.voice) {
            voice.tell(fitted);
        }
        character_lock::send(&mut node.characters, &quote.fitted.references);
        node.endpoint = Some(endpoint.clone());
        node.cost = Some(quote.cost);
        node.camera = quote.fitted.camera.clone();
        StandIn {
            node,
            fallback: Some(fallback),
        }
    }

    /// The Node's failure with `error`, the last thing that went wrong, now
    /// that it goes to no other Endpoint, `missed` among them.
    pub(crate) fn give_up(self, error: ExecError, missed: Vec<MissedFallback>) -> NodeFailure {
        let ExecError::Failed { reason, failure } = &error else {
            return error.into();
        };
        let mut words = match &self.tried[..] {
            [] | [_] => reason.clone(),
            tried => format!("every Endpoint tried is down: {}", in_order(tried)),
        };
        let is_ruled_out = |m: &&MissedFallback| matches!(m.why, WhyMissed::RuledOut { .. });
        if let Some(best) = missed.iter().find(|missed| !is_ruled_out(missed)) {
            words = format!("{words}. The Job could have gone to {best}");
        } else if !missed.is_empty() {
            let reasons: Vec<String> = missed.iter().map(ToString::to_string).collect();
            words = format!("{words}. It can go nowhere else: {}", reasons.join("; "));
        }
        NodeFailure {
            error: ExecError::Failed {
                reason: words,
                failure: self
                    .tried
                    .first()
                    .map_or(*failure, |first| first.error.kind),
            },
            tried: self.tried,
            missed,
        }
    }

    /// The Node's failure with `error`, which another Endpoint would not help.
    pub(crate) fn stop(self, error: ExecError) -> NodeFailure {
        let error = match error {
            ExecError::Failed { reason, failure } if !self.tried.is_empty() => ExecError::Failed {
                reason: format!(
                    "{reason}. Before that it was tried on {}",
                    in_order(&self.tried)
                ),
                failure,
            },
            error => error,
        };
        NodeFailure {
            error,
            tried: self.tried,
            missed: self.barred,
        }
    }
}

/// Whether two videos are as large and as long, and have as many Frames as
/// far as both say. An Endpoint that has a rate of its own doesn't.
fn is_alike(one: Extent, other: Extent) -> bool {
    let frames = one.frames.zip(other.frames);
    (one.frame_size, one.duration) == (other.frame_size, other.duration)
        && frames.is_none_or(|(one, other)| one == other)
}

/// Why `endpoint`, which no filter rules out, still can't stand in for the
/// Endpoint chosen for `ask`, which wants one of `model`.
fn unfit(
    ask: &Ask,
    model: &ModelId,
    endpoint: &EndpointDescriptor,
    quote: &Quote,
) -> Option<WhyMissed> {
    if endpoint.model != *model && !ask.allow_other_models {
        let model = endpoint.model.clone();
        return Some(WhyMissed::OtherModel { model });
    }
    // The one limit that compile fits a request to without a word: there it
    // is the best that Endpoint can do, and here it would be a loss.
    let sizes = (
        ask.wishes.frame_size,
        ask.made.frame_size,
        quote.made.frame_size,
    );
    if let (Some(asked), Some(compiled), Some(made)) = sizes
        && short_side(made) < short_side(asked)
        && short_side(made) < short_side(compiled)
    {
        return Some(WhyMissed::LessThanAsked { asked, made });
    }
    ask.feeds
        .filter(|fed| !fed.takes_either(quote.made, ask.made))
        .map(|fed| WhyMissed::OtherExtent { node: fed.node })
}

/// The form `taken`, if it follows a camera less closely than `compiled`.
fn lesser(compiled: Option<&CameraForm>, taken: Option<&CameraForm>) -> Option<CameraForm> {
    let (compiled, taken) = (compiled?, taken?);
    (taken.rank() > compiled.rank()).then(|| taken.clone())
}

/// How many images of each Character are `sent`, if that isn't all that was
/// compiled to be.
fn fewer(compiled: &[CharacterWish], sent: &[u32]) -> Option<Vec<u32>> {
    let all = compiled.iter().map(|wish| wish.images.unwrap_or_default());
    (!all.eq(sent.iter().copied())).then(|| sent.to_vec())
}

/// How many sounds of the Voice `asked` for are sent as `fitted`, if that isn't
/// all that was compiled to be.
fn fewer_sounds(asked: Option<&SpeechWish>, fitted: &Fitted) -> Option<u32> {
    let all = count(asked?.voice.as_ref()?.references.len());
    match fitted.voice {
        Some(FittedVoice::References(sent)) if sent < all => Some(sent),
        _ => None,
    }
}

fn in_order(tried: &[FailedTry]) -> String {
    let tried: Vec<String> = tried.iter().map(ToString::to_string).collect();
    tried.join(", then ")
}

/// The params that `asked` has otherwise than `compiled`, by name.
fn changed(
    compiled: &BTreeMap<String, ParamValue>,
    asked: &BTreeMap<String, ParamValue>,
) -> Vec<ChangedParam> {
    let mut names: Vec<&String> = compiled.keys().chain(asked.keys()).collect();
    names.sort_unstable();
    names.dedup();
    let differs = names
        .into_iter()
        .filter(|name| compiled.get(*name) != asked.get(*name));
    differs
        .map(|name| ChangedParam {
            param: name.clone(),
            compiled: compiled.get(name).cloned(),
            asked: asked.get(name).cloned(),
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::fitting::LimitUnmet;
    use crate::model::Resolution;
    use crate::time::Rational;

    /// The fallback of a Job that went to `ran_on`, of `other_model` if that
    /// is another, because `a` was down.
    pub(crate) fn to(ran_on: &str, other_model: Option<&str>) -> Fallback {
        Fallback {
            voice_references: None,
            camera: None,
            references: None,
            chosen: EndpointId("a".to_owned()),
            ran_on: EndpointId(ran_on.to_owned()),
            other_model: other_model.map(|model| ModelId(model.to_owned())),
            tried: vec![FailedTry {
                endpoint: EndpointId("a".to_owned()),
                error: JobFailure::new(FailureKind::Unavailable, "down"),
            }],
            changed: Vec::new(),
        }
    }

    fn key(of: &str) -> CacheKey {
        CacheKey(BlobHash::of(of.as_bytes()))
    }

    fn size(width: u32, height: u32) -> Format {
        Format::new(width, height).unwrap()
    }

    /// A Node that asked for a 1080p video of 4 s, and gets one.
    fn ask(node: &str) -> Ask {
        let whole = Extent {
            frame_size: Some(size(1920, 1080)),
            duration: Some(Rational::whole(4)),
            ..Extent::default()
        };
        Ask {
            key: key(node),
            capability: Capability::TextToVideo,
            pin: None,
            allow_other_models: false,
            wishes: Wishes {
                frame_size: whole.frame_size,
                duration: whole.duration,
                ..Wishes::default()
            },
            made: whole,
            feeds: None,
        }
    }

    #[test]
    fn only_what_says_nothing_of_the_request_is_an_outage() {
        let outages = |local| {
            let kinds = FailureKind::ALL.into_iter().map(Some).chain([None]);
            kinds
                .filter(|kind| is_outage(*kind, local))
                .collect::<Vec<_>>()
        };

        let down = [
            Some(FailureKind::Unavailable),
            Some(FailureKind::Overloaded),
        ];
        assert_eq!(outages(false), down);
        assert_eq!(
            outages(true),
            [&down[..], &[Some(FailureKind::OutOfMemory)]].concat()
        );
        let undownloaded = is_outage(Some(FailureKind::NotDownloaded), true);
        assert!(
            !undownloaded,
            "a cloud Endpoint would hide it, and cost money"
        );
    }

    #[test]
    fn a_result_is_taken_only_if_every_pin_behind_it_allows_it() {
        let asks = |change: fn(&mut Ask)| {
            let mut film = ask("film");
            change(&mut film);
            Asks([(NodeId(1), film), (NodeId(2), ask("next"))].into())
        };
        let same = Fallbacks::from([(key("film"), to("b", None))]);
        let other = Fallbacks::from([(key("film"), to("b", Some("wan")))]);
        let pinned = |ask: &mut Ask| ask.pin = Some(NodePin::Endpoint(EndpointId("a".into())));
        let to_model = |ask: &mut Ask| {
            let model = ModelId("kling".into());
            ask.pin = Some(NodePin::Model { model });
        };

        assert!(asks(pinned).take(&Fallbacks::new()));
        assert!(
            !asks(pinned).take(&same),
            "also as what the next Node works from"
        );
        assert!(asks(to_model).take(&same));
        assert!(!asks(to_model).take(&other));
        assert!(asks(|ask| ask.allow_other_models = true).take(&other));
        assert!(asks(|_| {}).take(&same));
        assert!(!asks(|_| {}).take(&other));
    }

    #[test]
    fn a_node_that_submitted_nothing_says_whether_others_may_do_it() {
        let attempt = || Attempt::new(Fallbacks::new(), Estimate::default(), None);
        assert_eq!(attempt().cause(), Cause::Other);

        let barred = attempt();
        let unmet = LimitUnmet::SoundTooLong {
            given: Rational::whole(9),
            longest: Rational::whole(8),
        };
        let reason = RejectionReason::LimitUnmet { unmet };
        let why = WhyMissed::RuledOut { reason };
        barred.bar(why.clone());
        assert_eq!(barred.cause(), Cause::Barred(Box::new(why)));
    }

    #[test]
    fn a_stand_in_makes_no_less_than_asked_and_nothing_else_than_the_next_node_expects() {
        let endpoint = EndpointDescriptor::new("b", "fake", "fake", "fake-1", &[]);
        let why = |ask: &Ask, frame_size, seconds| {
            let quote = Quote {
                fitted: Default::default(),
                made: Extent {
                    frame_size: Some(frame_size),
                    duration: Some(Rational::whole(seconds)),
                    ..Extent::default()
                },
                cost: Estimate::default(),
            };
            unfit(ask, &endpoint.model, &endpoint, &quote)
        };
        let (full, small) = (size(1920, 1080), size(1280, 720));
        let less = |made| Some(WhyMissed::LessThanAsked { asked: full, made });

        let plain = ask("film");
        assert_eq!(why(&plain, full, 4), None);
        assert_eq!(why(&plain, size(3840, 2160), 8), None, "more is fine");
        assert_eq!(why(&plain, small, 4), less(small));
        let already_small = Ask {
            made: Extent {
                frame_size: Some(small),
                ..plain.made
            },
            ..ask("film")
        };
        assert_eq!(why(&already_small, small, 4), None, "no less than compiled");
        let smallest = size(854, 480);
        assert_eq!(why(&already_small, smallest, 4), less(smallest));

        let to = |by_picture| Ask {
            feeds: Some(Fed {
                node: NodeId(3),
                by_picture,
            }),
            ..ask("film")
        };
        let feeding = to(true);
        assert_eq!(why(&feeding, full, 4), None);
        let node = NodeId(3);
        assert_eq!(
            why(&feeding, full, 8),
            Some(WhyMissed::OtherExtent { node })
        );
        let larger = size(3840, 2160);
        assert_eq!(
            why(&feeding, larger, 4),
            Some(WhyMissed::OtherExtent { node })
        );
        // What is only heard has no size.
        assert_eq!(why(&to(false), larger, 4), None);
        assert_eq!(
            why(&to(false), full, 8),
            Some(WhyMissed::OtherExtent { node })
        );
    }

    #[test]
    fn what_was_asked_otherwise_is_said_param_by_param() {
        let of = |params: &[(&str, ParamValue)]| {
            let owned = params
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()));
            owned.collect::<BTreeMap<_, _>>()
        };
        let named = |r| ParamValue::Resolution(crate::fitting::ResolutionChoice::Named(r));
        let seconds = |s| ParamValue::Rational(Rational::whole(s));
        let compiled = of(&[
            ("duration", seconds(4)),
            ("prompt", ParamValue::Text("a lighthouse".to_owned())),
            ("resolution", named(Resolution::new(1080).unwrap())),
        ]);
        let asked = of(&[
            ("duration", seconds(5)),
            ("prompt", ParamValue::Text("a lighthouse".to_owned())),
        ]);

        assert_eq!(changed(&compiled, &compiled), []);
        assert_eq!(
            changed(&compiled, &asked),
            [
                ChangedParam {
                    param: "duration".to_owned(),
                    compiled: Some(seconds(4)),
                    asked: Some(seconds(5)),
                },
                ChangedParam {
                    param: "resolution".to_owned(),
                    compiled: Some(named(Resolution::new(1080).unwrap())),
                    asked: None,
                },
            ]
        );
    }
}
