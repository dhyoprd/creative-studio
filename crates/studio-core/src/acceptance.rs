//! Run acceptance: what a Run needs its user to agree to before it starts,
//! and what they agreed to. A Run that would spend above the project's
//! threshold, send the user's media somewhere for the first time, download a
//! Model or repeat a Job that may already have been billed is refused once,
//! with everything it needs, and the client sends it again with a
//! [`RunAcceptance`].
//!
//! The same rules hold for each Job as it is about to be submitted, because
//! what a Run was let start on can change under it: a cached result turns out
//! to be damaged, or the Run that was making one fails. See [`Clearance`].

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compile::{CacheKey, DagNode, ExecutionDag, price_in_doubt};
use crate::consents::Consent;
use crate::error::Error;
use crate::graph::NodeId;
use crate::ledger::JobRecordId;
use crate::money::Usd;
use crate::pricing::Estimate;
use crate::providers::{EndpointId, ProviderId};
use crate::reuse::Reuse;
use crate::speech::VoiceRecording;
use crate::voice::{ProviderVoice, VoiceId};
use crate::weights::{
    ConsentGap, Licence, WeightError, WeightManifest, WeightStore, size_in_words,
};

/// One thing a Run needs its user to agree to. More kinds may join; a client
/// that meets one it doesn't know can't agree to it for its user.
///
/// Two needs are the same if they are equal, so one that names another
/// Endpoint or another Job has not been agreed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "need", rename_all = "snake_case")]
pub enum RunNeed {
    /// Its new cost is more than `above`: the accepted maximum if it is more
    /// than that, and else the project's confirm threshold. It is agreed to
    /// with [`RunAcceptance::max_cost_usd`], and not as an item.
    Cost { above: Usd },
    /// What the Job of `node` will cost isn't known, only that it is no less
    /// than its estimate: it goes by the length or size of something not yet
    /// made. So no amount can be promised to cover it, whatever the threshold
    /// or the accepted maximum.
    OpenCost { node: NodeId },
    /// `provider` lists so much more for the Endpoint of `node` than was known
    /// that it may be a mistake. By that its Job would cost `listed`, and not
    /// `known`. It is asked for in place of `open_cost`, and says as little
    /// about what is billed in the end.
    PriceInDoubt {
        node: NodeId,
        provider: ProviderId,
        known: Usd,
        listed: Usd,
    },
    /// `endpoint`, which isn't on this machine, would be sent the user's
    /// media for the first time: images, video or audio that they imported,
    /// or that was made from such. Agreeing is remembered for this user, in
    /// every project.
    MediaConsent {
        endpoint: EndpointId,
        /// What becomes of the media there, for the user to know: the
        /// Endpoint's `media_terms`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terms: Option<String>,
    },
    /// Recordings of `voice` would be sent to an Endpoint that isn't on this
    /// machine, to speak as whoever is heard in them, and the user has to be
    /// allowed to use that person's voice. Agreeing is remembered for this
    /// user, for each of `recordings`, in every project and at every Endpoint.
    VoiceConsent {
        voice: VoiceId,
        /// What the Voice is called.
        name: String,
        /// All that there are of the Voice, of which an Endpoint may take only
        /// the first.
        recordings: Vec<VoiceRecording>,
    },
    /// The weights in `manifest`, `size` bytes in all, aren't on this machine
    /// and would be downloaded: which files, from where, under which licence
    /// and with which rights to what the Model makes. Agreeing is remembered
    /// for this user, for these very files, until they are deleted.
    Download { manifest: WeightManifest, size: u64 },
    /// `licence` has conditions, and files that would be downloaded for
    /// `endpoint` come under it. Accepting it is remembered for this user,
    /// for these very files.
    AcceptLicence {
        endpoint: EndpointId,
        licence: Licence,
    },
    /// `node` was given to a Provider before as `job`, whose fate is unknown:
    /// it may have been billed, and a Run submits another. One that was
    /// dismissed asks nothing. To clone a Voice, `node` is 0, which no Node is.
    RepeatUnknownJob { node: NodeId, job: JobRecordId },
    /// `clone`, which is called `name`, would be deleted from the user's account
    /// with its Provider, and nothing brings it back. Only `remove_clone` needs
    /// this.
    RemoveClone {
        #[serde(flatten)]
        clone: ProviderVoice,
        name: String,
    },
}

/// What the user agreed to for one Run. It covers exactly what it says: a
/// Run that has come to need anything else is refused again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunAcceptance {
    /// The most the Run may newly cost, in US dollars, for this Run only. It
    /// takes the place of the project's confirm threshold, also if it is
    /// lower. Without it the threshold stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<Usd>,
    /// The other needs agreed to, as the refusal listed them, and those that a
    /// Job lacked to go to another Endpoint once its own had failed. One that
    /// the Run doesn't come to have changes nothing, nor does a `cost` one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<RunNeed>,
}

/// What a Run needs, in words.
pub(crate) fn in_words(new_cost: Estimate, needs: &[RunNeed]) -> String {
    let words = needs.iter().map(|need| match need {
        RunNeed::Cost { above } => format!(
            "it would cost {}${}, above ${above}",
            if new_cost.minimum { "at least " } else { "" },
            new_cost.usd
        ),
        RunNeed::OpenCost { node } => {
            format!("what {} will cost can't be known beforehand", named(*node))
        }
        RunNeed::PriceInDoubt {
            node,
            provider,
            known,
            listed,
        } => format!(
            "what {} will cost is in doubt, as {}",
            named(*node),
            price_in_doubt(provider, *known, *listed)
        ),
        RunNeed::MediaConsent { endpoint, terms } => {
            let terms = terms.as_ref().map(|terms| format!(" ({terms})"));
            let terms = terms.unwrap_or_default();
            format!("it would send your media to {endpoint} for the first time{terms}")
        }
        RunNeed::VoiceConsent { name, .. } => format!(
            "it would send recordings of the Voice {name}, whose voice you have to be allowed \
             to use"
        ),
        RunNeed::Download { manifest, size } => format!(
            "it would download {}, the weights of {}",
            size_in_words(*size),
            manifest.endpoint
        ),
        RunNeed::AcceptLicence { endpoint, licence } => format!(
            "the weights of {endpoint} come under a licence to accept, {} ({})",
            licence.name, licence.url
        ),
        RunNeed::RepeatUnknownJob { node, job } => format!(
            "it would submit {} again, whose Job {job} may already have been billed",
            named(*node)
        ),
        RunNeed::RemoveClone { clone, name } => format!(
            "it would delete the clone {name} from your account with {} for good",
            clone.provider.0
        ),
    });
    words.collect::<Vec<_>>().join("; ")
}

/// What a Job is for, in words.
fn named(node: NodeId) -> String {
    match node {
        NodeId::NONE => "the Voice".to_owned(),
        node => format!("Node {node}"),
    }
}

/// The Jobs a Node would repeat without knowing their fate, by the ledger.
pub(crate) trait UnknownJobs {
    fn of(&self, node: &DagNode) -> Result<Vec<JobRecordId>, Error>;
}

/// What a Run may do without asking.
#[derive(Debug)]
pub(crate) struct Terms {
    /// The project's confirm threshold.
    threshold: Usd,
    accepted: RunAcceptance,
    /// What the user agreed to with an earlier Run.
    consented: Consent,
    weights: Weights,
}

/// The weight store, which knows what is there and what the user agreed to.
struct Weights(Arc<dyn WeightStore>);

impl Weights {
    /// The weights a Job of `node` would have to download first, with what
    /// its user has yet to agree to.
    fn to_download(&self, node: &DagNode) -> Option<(&WeightManifest, ConsentGap)> {
        let endpoint = &node.endpoint.as_ref()?.id;
        let mut manifests = self.0.manifests().iter();
        let manifest = manifests.find(|manifest| manifest.endpoint == *endpoint)?;
        let is_there = self.0.is_downloaded(manifest);
        (!is_there).then(|| (manifest, self.0.consent_gap(manifest)))
    }

    /// Remembers that the user agreed to what a Job of `node` would download.
    fn agree(&self, node: &DagNode) -> Result<(), WeightError> {
        match self.to_download(node) {
            Some((manifest, gap)) if !gap.is_closed() => {
                self.0.agree_to_download(manifest)?;
                self.0.accept_licences(manifest)
            }
            _ => Ok(()),
        }
    }
}

impl fmt::Debug for Weights {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Weights")
    }
}

impl Terms {
    pub(crate) fn new(
        threshold: Usd,
        accepted: RunAcceptance,
        consented: Consent,
        weights: Arc<dyn WeightStore>,
    ) -> Terms {
        Terms {
            threshold,
            accepted,
            consented,
            weights: Weights(weights),
        }
    }

    /// Lets a Run of `dag` start, which finds what `reuse` says, or refuses
    /// it with everything it needs, what was accepted included, so that the
    /// next acceptance can be made from this list alone.
    pub(crate) fn admit(
        self,
        dag: &ExecutionDag,
        reuse: &Reuse,
        unknown: &impl UnknownJobs,
    ) -> Result<Clearance, Error> {
        self.admit_jobs(&reuse.missing(dag), reuse.new_cost, unknown)
    }

    /// As [`Terms::admit`], for work that submits a Job for each of the Nodes
    /// `submitted`, which newly cost `new_cost`.
    pub(crate) fn admit_jobs(
        self,
        submitted: &[&DagNode],
        new_cost: Estimate,
        unknown: &impl UnknownJobs,
    ) -> Result<Clearance, Error> {
        let needs = self.needs(submitted, new_cost, unknown)?;
        if !self.unmet(&needs, new_cost).is_empty() {
            return Err(Error::AcceptanceRequired { new_cost, needs });
        }
        let mut new_consents = Consent::default();
        for node in submitted {
            new_consents.extend(&Consent::needed_for(node));
        }
        let mut agreed_weights: Vec<WeightManifest> = Vec::new();
        for node in submitted {
            if let Some((manifest, gap)) = self.weights.to_download(node)
                && !gap.is_closed()
                && !agreed_weights.contains(manifest)
            {
                agreed_weights.push(manifest.clone());
            }
        }
        Ok(Clearance {
            terms: self,
            new_consents,
            agreed_weights,
            counted: Mutex::new(Counted(
                submitted
                    .iter()
                    .map(|node| (node.key, node.cost.unwrap_or_default()))
                    .collect(),
            )),
        })
    }

    /// Everything a Run needs that submits `nodes` and newly costs
    /// `new_cost`, whether or not it was accepted.
    fn needs(
        &self,
        nodes: &[&DagNode],
        new_cost: Estimate,
        unknown: &impl UnknownJobs,
    ) -> Result<Vec<RunNeed>, Error> {
        let mut needs = Vec::new();
        let mut need = |need: RunNeed| {
            if !needs.contains(&need) {
                needs.push(need);
            }
        };
        let limits = [self.limit(), self.threshold];
        if let Some(above) = limits.into_iter().find(|&limit| new_cost.usd > limit) {
            need(RunNeed::Cost { above });
        }
        for node in nodes {
            let Some(cost) = node.cost.filter(|cost| cost.minimum) else {
                continue;
            };
            let doubted = node.endpoint.as_ref().and_then(|endpoint| {
                Some(RunNeed::PriceInDoubt {
                    node: node.id,
                    provider: endpoint.provider.clone(),
                    known: cost.usd,
                    listed: endpoint.price.as_ref()?.doubted(cost.usd)?,
                })
            });
            need(doubted.unwrap_or(RunNeed::OpenCost { node: node.id }));
        }
        for node in nodes {
            let asked = Consent::needed_for(node);
            if let Some(endpoint) = &node.endpoint
                && !self.consented.media.is_superset(&asked.media)
            {
                need(RunNeed::MediaConsent {
                    endpoint: endpoint.id.clone(),
                    terms: endpoint.media_terms.clone(),
                });
            }
            if let Some(voice) = &node.voice
                && !self.consented.voices.is_superset(&asked.voices)
            {
                need(RunNeed::VoiceConsent {
                    voice: voice.voice,
                    name: voice.name.clone(),
                    recordings: voice.recordings(),
                });
            }
        }
        for node in nodes {
            let Some((manifest, gap)) = self.weights.to_download(node) else {
                continue;
            };
            if gap.download {
                need(RunNeed::Download {
                    manifest: manifest.clone(),
                    size: manifest.size(),
                });
            }
            for licence in gap.licences {
                let endpoint = manifest.endpoint.clone();
                need(RunNeed::AcceptLicence { endpoint, licence });
            }
        }
        for node in nodes.iter().filter(|node| node.endpoint.is_some()) {
            for job in unknown.of(node)? {
                need(RunNeed::RepeatUnknownJob { node: node.id, job });
            }
        }
        Ok(needs)
    }

    /// Those of `needs` that weren't accepted for a Run that newly costs
    /// `new_cost`.
    fn unmet(&self, needs: &[RunNeed], new_cost: Estimate) -> Vec<RunNeed> {
        let unmet = needs.iter().filter(|need| match need {
            RunNeed::Cost { .. } => new_cost.usd > self.limit(),
            agreed => !self.accepted.items.contains(agreed),
        });
        unmet.cloned().collect()
    }

    /// The most a Run may newly cost.
    fn limit(&self) -> Usd {
        self.accepted.max_cost_usd.unwrap_or(self.threshold)
    }
}

/// What a Run was let start on. Every Job is held against it once more just
/// before it is submitted, so that a Run never does what nobody agreed to:
/// not for a result that was cached or on its way when it started and is gone
/// since, and not for a Job whose fate has become unknown meanwhile.
#[derive(Debug)]
pub(crate) struct Clearance {
    terms: Terms,
    new_consents: Consent,
    agreed_weights: Vec<WeightManifest>,
    counted: Mutex<Counted>,
}

/// What a Run submits, as far as anybody knows by now: for each key what its
/// Jobs cost, those that failed before another took over included.
#[derive(Debug)]
struct Counted(BTreeMap<CacheKey, Estimate>);

/// Why a Run may not submit a Job.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Refusal {
    /// It would newly cost `new_cost` by now, and nobody agreed to `needs`.
    Needs {
        new_cost: Estimate,
        needs: Vec<RunNeed>,
    },
    /// The ledger can't say what the Job would repeat.
    Unreadable(String),
    /// What the user agreed to download can't be remembered, and the Job
    /// would go by that.
    Forgotten(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Needs { new_cost, needs } => f.write_str(&in_words(*new_cost, needs)),
            Refusal::Unreadable(error) => write!(f, "cannot read the Job ledger: {error}"),
            Refusal::Forgotten(error) => {
                write!(f, "cannot remember what was agreed to: {error}")
            }
        }
    }
}

impl Clearance {
    /// What the user agreed to for the Run to start, and may have agreed to
    /// before.
    pub(crate) fn new_consents(&self) -> &Consent {
        &self.new_consents
    }

    /// The weights whose download or licences the user agreed to for this Run.
    pub(crate) fn agreed_weights(&self) -> &[WeightManifest] {
        &self.agreed_weights
    }

    /// Whether the Run may submit a Job for `node` now, for which it has
    /// `paid` that much already in Jobs that failed. It is all of what the Run
    /// newly costs that has to be covered, and not that Job alone.
    pub(crate) fn check(
        &self,
        node: &DagNode,
        paid: Estimate,
        unknown: &impl UnknownJobs,
    ) -> Result<(), Refusal> {
        // Held throughout, so that Nodes checked together add up.
        let mut counted = self.counted();
        let of_node = paid + node.cost.unwrap_or_default();
        let others = counted.0.iter().filter(|(key, _)| **key != node.key);
        let new_cost = others.map(|(_, cost)| *cost).sum::<Estimate>() + of_node;
        let needs = self.terms.needs(&[node], new_cost, unknown);
        let needs = needs.map_err(|error| Refusal::Unreadable(error.to_string()))?;
        let needs = self.terms.unmet(&needs, new_cost);
        if !needs.is_empty() {
            return Err(Refusal::Needs { new_cost, needs });
        }
        // A download that was agreed to, but wasn't needed when the Run
        // started, isn't remembered yet, and the Job goes by that.
        let agreed = self.terms.weights.agree(node);
        agreed.map_err(|error| Refusal::Forgotten(error.to_string()))?;
        counted.0.insert(node.key, of_node);
        Ok(())
    }

    /// The Jobs for `key` have all failed by now, and cost `paid`: what the
    /// last was expected to cost is free for others.
    pub(crate) fn settle(&self, key: CacheKey, paid: Estimate) {
        self.counted().0.insert(key, paid);
    }

    fn counted(&self) -> MutexGuard<'_, Counted> {
        // Every update is a single insert.
        self.counted.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::blobs::BlobHash;
    use crate::model::Revision;
    use crate::node_types::{NodeTypeId, NodeVersion};
    use crate::providers::EndpointDescriptor;
    use crate::providers::{ModelId, OutputRights};
    use crate::reuse::Standing;
    use crate::services::NoWeights;
    use crate::storyboard::ShotId;
    use crate::weights::{ModelStatus, WeightFile, WeightFormat, WeightHash, WeightWatch};

    /// What no Job has cost yet.
    const FREE: Estimate = Estimate::exactly(Usd::ZERO);

    const FLUX: &str = "fal/flux";
    const KLING: &str = "fal/kling";

    /// The unknown Jobs by the Node they would be repeated for.
    struct Ledger(Vec<(NodeId, JobRecordId)>);

    impl UnknownJobs for Ledger {
        fn of(&self, node: &DagNode) -> Result<Vec<JobRecordId>, Error> {
            let of_node = self.0.iter().filter(|(id, _)| *id == node.id);
            Ok(of_node.map(|(_, job)| *job).collect())
        }
    }

    fn exactly(cents: u64) -> Estimate {
        Estimate::exactly(Usd::from_cents(cents))
    }

    fn at_least(cents: u64) -> Estimate {
        Estimate {
            minimum: true,
            ..exactly(cents)
        }
    }

    /// A Node with a Job on the cloud Endpoint `endpoint`.
    fn node(id: u64, endpoint: &str, cost: Estimate) -> DagNode {
        DagNode {
            voice: None,
            characters: Vec::new(),
            camera: None,
            id: NodeId(id),
            node_type: NodeTypeId::new("any"),
            version: NodeVersion::Native(1),
            params: Default::default(),
            assets: Default::default(),
            set: None,
            seed: 0,
            endpoint: Some(EndpointDescriptor::new(endpoint, "fal", "any", "1", &[])),
            cost: Some(cost),
            takes_user_media: false,
            makes_user_media: false,
            made_from: Vec::new(),
            warnings: Vec::new(),
            rejected: Vec::new(),
            sound_length: None,
            inputs: Vec::new(),
            output: false,
            key: CacheKey(BlobHash::of(&id.to_le_bytes())),
        }
    }

    fn with_media(id: u64, endpoint: &str) -> DagNode {
        DagNode {
            takes_user_media: true,
            ..node(id, endpoint, exactly(1))
        }
    }

    fn consent(endpoint: &str) -> RunNeed {
        RunNeed::MediaConsent {
            endpoint: EndpointId(endpoint.to_owned()),
            terms: None,
        }
    }

    /// Whether a Run of `nodes` may start over a threshold of $1.00, where the
    /// results of the Nodes `cached` are there and `ledger` has unknown Jobs.
    fn admitted(
        nodes: &[DagNode],
        cached: &[u64],
        ledger: &Ledger,
        accepted: RunAcceptance,
    ) -> Result<Clearance, (Estimate, Vec<RunNeed>)> {
        admitted_with(Arc::new(NoWeights), nodes, cached, ledger, accepted)
    }

    /// [`admitted`] on a machine with the store `weights`.
    fn admitted_with(
        weights: Arc<dyn WeightStore>,
        nodes: &[DagNode],
        cached: &[u64],
        ledger: &Ledger,
        accepted: RunAcceptance,
    ) -> Result<Clearance, (Estimate, Vec<RunNeed>)> {
        let dag = ExecutionDag {
            owner: ShotId(1).into(),
            revision: Revision(1),
            nodes: nodes.to_vec(),
            cost: Estimate::default(),
            est_cost_usd: 0.0,
        };
        let reuse = Reuse::of(&dag, |node| match cached.contains(&node.id.0) {
            true => Standing::Cached,
            false => Standing::Missing,
        });
        let terms = Terms::new(Usd::from_cents(100), accepted, Consent::default(), weights);
        match terms.admit(&dag, &reuse, ledger) {
            Ok(clearance) => Ok(clearance),
            Err(Error::AcceptanceRequired { new_cost, needs }) => Err((new_cost, needs)),
            Err(other) => panic!("{other}"),
        }
    }

    fn needs(nodes: &[DagNode], cached: &[u64], accepted: RunAcceptance) -> Vec<RunNeed> {
        let refused = admitted(nodes, cached, &Ledger(Vec::new()), accepted);
        refused.err().map(|(_, needs)| needs).unwrap_or_default()
    }

    fn at_most(cents: u64) -> RunAcceptance {
        RunAcceptance {
            max_cost_usd: Some(Usd::from_cents(cents)),
            ..RunAcceptance::default()
        }
    }

    fn agreeing_to(items: &[RunNeed]) -> RunAcceptance {
        RunAcceptance {
            items: items.to_vec(),
            ..RunAcceptance::default()
        }
    }

    /// A store of one Model, which has or lacks its weights and a consent.
    struct OneModel {
        manifest: WeightManifest,
        downloaded: bool,
        gap: ConsentGap,
        /// What it was told that the user agrees to.
        told: Mutex<Vec<&'static str>>,
    }

    impl WeightStore for OneModel {
        fn manifests(&self) -> &[WeightManifest] {
            std::slice::from_ref(&self.manifest)
        }

        fn is_downloaded(&self, _: &WeightManifest) -> bool {
            self.downloaded
        }

        fn lets_jobs_download(&self) -> bool {
            true
        }

        fn consent_gap(&self, _: &WeightManifest) -> ConsentGap {
            self.gap.clone()
        }

        fn status(&self, _: &WeightManifest) -> ModelStatus {
            unreachable!("it takes locks, which a compile has no time for")
        }

        fn agree_to_download(&self, _: &WeightManifest) -> Result<(), WeightError> {
            self.told.lock().unwrap().push("download");
            Ok(())
        }

        fn accept_licences(&self, _: &WeightManifest) -> Result<(), WeightError> {
            self.told.lock().unwrap().push("licences");
            Ok(())
        }

        fn download(&self, _: &WeightManifest, _: &mut WeightWatch) -> Result<(), WeightError> {
            unreachable!("only a Job does")
        }

        fn verify(&self, _: &WeightManifest, _: &mut WeightWatch) -> Result<(), WeightError> {
            unreachable!("nobody asked")
        }

        fn delete(&self, _: &WeightManifest) -> Result<(), WeightError> {
            unreachable!("nobody asked")
        }
    }

    const DEPTH: &str = "local/depth";

    /// The weights of [`DEPTH`], whose contents `build` stands for.
    fn weights(build: u8) -> WeightManifest {
        WeightManifest {
            endpoint: EndpointId(DEPTH.to_owned()),
            model: ModelId("depth".to_owned()),
            files: vec![WeightFile {
                name: "model.safetensors".to_owned(),
                source: "https://weights.example/model".to_owned(),
                size: 99_000_000,
                sha256: WeightHash::new([build; 32]),
                format: WeightFormat::Safetensors,
                licence: Licence {
                    id: "research".to_owned(),
                    name: "Research Licence".to_owned(),
                    url: "https://weights.example/licence".to_owned(),
                    permissive: false,
                },
                output_rights: OutputRights::NonCommercial,
                converted_from: None,
            }],
            note: None,
        }
    }

    #[test]
    fn a_download_and_its_licence_are_asked_about_until_agreed_to_or_there() {
        let nodes = [1, 2].map(|id| node(id, DEPTH, Estimate::default()));
        let licence = weights(1).files[0].licence.clone();
        let open = ConsentGap {
            download: true,
            licences: vec![licence.clone()],
        };
        let admit = |build, downloaded, gap: &ConsentGap, cached: &[u64], items: &[RunNeed]| {
            let store = OneModel {
                manifest: weights(build),
                downloaded,
                gap: gap.clone(),
                told: Mutex::default(),
            };
            let none = Ledger(Vec::new());
            let admitted =
                admitted_with(Arc::new(store), &nodes, cached, &none, agreeing_to(items));
            admitted
                .map(|clearance| clearance.agreed_weights().to_vec())
                .map_err(|(_, needs)| needs)
        };
        let download = |build| RunNeed::Download {
            manifest: weights(build),
            size: 99_000_000,
        };
        let accept = RunNeed::AcceptLicence {
            endpoint: EndpointId(DEPTH.to_owned()),
            licence,
        };
        let both = [download(1), accept.clone()];

        assert_eq!(admit(1, false, &open, &[], &[]), Err(both.to_vec()));
        for one in &both {
            let refused = admit(1, false, &open, &[], std::slice::from_ref(one));
            assert_eq!(refused, Err(both.to_vec()), "both are needed");
        }
        assert_eq!(admit(1, false, &open, &[], &both), Ok(vec![weights(1)]));
        assert_eq!(
            admit(2, false, &open, &[], &both),
            Err(vec![download(2), accept.clone()]),
            "it was for other files"
        );

        let licence_only = ConsentGap {
            download: false,
            ..open.clone()
        };
        assert_eq!(admit(1, false, &licence_only, &[], &[]), Err(vec![accept]));
        assert_eq!(
            admit(1, false, &ConsentGap::default(), &[], &[]),
            Ok(vec![])
        );
        assert_eq!(admit(1, true, &open, &[], &[]), Ok(vec![]), "it is there");
        assert_eq!(admit(1, false, &open, &[1, 2], &[]), Ok(vec![]), "cached");
    }

    /// Such as when a cached result turns out to be damaged.
    #[test]
    fn a_download_that_comes_up_later_needs_consent_too_which_is_then_remembered() {
        let nodes = [node(1, DEPTH, Estimate::default())];
        let store = Arc::new(OneModel {
            manifest: weights(1),
            downloaded: false,
            gap: ConsentGap {
                download: true,
                licences: Vec::new(),
            },
            told: Mutex::default(),
        });
        let none = Ledger(Vec::new());
        let start = |accepted| admitted_with(store.clone(), &nodes, &[1], &none, accepted).unwrap();
        let told = || store.told.lock().unwrap().clone();

        let refused = start(RunAcceptance::default()).check(&nodes[0], FREE, &none);

        let words = "it would download 99 MB, the weights of local/depth";
        assert_eq!(refused.unwrap_err().to_string(), words);
        assert_eq!(told(), [""; 0]);

        let download = RunNeed::Download {
            manifest: weights(1),
            size: 99_000_000,
        };
        let run = start(agreeing_to(&[download]));
        assert!(run.agreed_weights().is_empty(), "nothing is missing yet");
        assert_eq!(run.check(&nodes[0], FREE, &none), Ok(()));
        assert_eq!(told(), ["download", "licences"]);
    }

    #[test]
    fn a_cost_is_asked_about_above_the_threshold_or_above_the_accepted_maximum() {
        let costing = |cents| [node(1, KLING, exactly(cents))];
        let above = |cents| {
            vec![RunNeed::Cost {
                above: Usd::from_cents(cents),
            }]
        };
        let asked = |cents, accepted| needs(&costing(cents), &[], accepted);

        assert_eq!(asked(100, RunAcceptance::default()), []);
        assert_eq!(asked(101, RunAcceptance::default()), above(100));
        assert_eq!(asked(101, at_most(101)), []);
        assert_eq!(asked(102, at_most(101)), above(101), "the price moved");
        assert_eq!(asked(50, at_most(49)), above(49), "below the threshold");
        assert_eq!(asked(50, at_most(50)), []);
        let agreed = agreeing_to(&above(100));
        assert_eq!(asked(101, agreed), above(100), "to no amount");
    }

    #[test]
    fn a_cost_nobody_can_know_is_covered_by_no_amount() {
        let nodes = [node(1, KLING, at_least(2)), node(2, FLUX, at_least(3))];
        let open = [1, 2].map(|id| RunNeed::OpenCost { node: NodeId(id) });

        assert_eq!(needs(&nodes, &[], RunAcceptance::default()), open);
        assert_eq!(needs(&nodes, &[], at_most(10_000)), open);
        assert_eq!(needs(&nodes, &[], agreeing_to(&open[..1])), open);
        assert_eq!(needs(&nodes, &[], agreeing_to(&open)), []);
        let over = RunAcceptance {
            items: open.to_vec(),
            ..at_most(4)
        };
        assert_eq!(needs(&nodes, &[], over).len(), 3, "it is $0.05 at least");
        assert_eq!(needs(&nodes, &[1, 2], RunAcceptance::default()), []);
    }

    #[test]
    fn an_endpoint_is_asked_about_once_and_only_if_it_is_sent_the_users_media() {
        let mut local = with_media(4, "local/flux");
        local.endpoint.as_mut().unwrap().local = true;
        let nodes = [
            with_media(1, KLING),
            with_media(2, KLING),
            node(3, "fal/sound", exactly(1)),
            local,
            with_media(5, FLUX),
        ];
        let both = [consent(KLING), consent(FLUX)];

        assert_eq!(needs(&nodes, &[], RunAcceptance::default()), both);
        assert_eq!(needs(&nodes, &[1], RunAcceptance::default()), both);
        assert_eq!(
            needs(&nodes, &[1, 2], RunAcceptance::default()),
            [consent(FLUX)],
            "what is cached is sent nowhere"
        );
        assert_eq!(needs(&nodes, &[], agreeing_to(&both[..1])), both);
        assert_eq!(needs(&nodes, &[], agreeing_to(&both)), []);
    }

    /// Agreeing to a consent that didn't say so isn't agreeing to it.
    #[test]
    fn a_consent_says_what_becomes_of_the_media() {
        let mut node = with_media(1, KLING);
        let terms = "it is kept for a day".to_owned();
        node.endpoint.as_mut().unwrap().media_terms = Some(terms.clone());
        let nodes = [node];
        let need = RunNeed::MediaConsent {
            endpoint: EndpointId(KLING.to_owned()),
            terms: Some(terms),
        };

        let asked = needs(&nodes, &[], RunAcceptance::default());

        assert_eq!(asked, std::slice::from_ref(&need));
        assert_eq!(
            in_words(exactly(1), std::slice::from_ref(&need)),
            format!(
                "it would send your media to {KLING} for the first time (it is kept for a day)"
            )
        );
        let agreed = |need| needs(&nodes, &[], agreeing_to(&[need]));
        assert_eq!(agreed(consent(KLING)), asked);
        assert_eq!(agreed(need), []);
    }

    #[test]
    fn a_job_of_unknown_fate_is_named_by_its_node_and_a_newer_one_is_not_covered() {
        let nodes = [node(1, KLING, exactly(1)), node(2, KLING, exactly(1))];
        let job = |node, job| (NodeId(node), JobRecordId(job));
        let repeat = |node, job| RunNeed::RepeatUnknownJob {
            node: NodeId(node),
            job: JobRecordId(job),
        };
        let asked = |ledger: &[(NodeId, JobRecordId)], accepted| {
            let refused = admitted(&nodes, &[], &Ledger(ledger.to_vec()), accepted);
            refused.err().map(|(_, needs)| needs).unwrap_or_default()
        };

        let another = [job(1, 7), job(1, 9)];
        assert_eq!(
            asked(&another, agreeing_to(&[repeat(1, 7)])),
            [repeat(1, 7), repeat(1, 9)],
            "the whole list again"
        );
    }

    #[test]
    fn a_job_nobody_foresaw_is_held_to_the_same_terms() {
        let none = Ledger(Vec::new());
        let nodes = [
            node(1, KLING, exactly(60)),
            node(2, KLING, exactly(40)),
            node(3, KLING, exactly(1)),
            with_media(4, FLUX),
        ];
        let start = || admitted(&nodes, &[2, 3, 4], &none, RunAcceptance::default()).unwrap();

        let run = start();
        assert_eq!(run.check(&nodes[0], FREE, &none), Ok(()));
        assert_eq!(run.check(&nodes[1], FREE, &none), Ok(()), "$1.00 in all");
        assert_eq!(run.check(&nodes[1], FREE, &none), Ok(()), "counted once");
        let over = run.check(&nodes[2], FREE, &none).unwrap_err().to_string();
        assert!(over.contains("$1.01, above $1.00"), "{over}");
        let sent = start()
            .check(&nodes[3], FREE, &none)
            .unwrap_err()
            .to_string();
        assert!(sent.contains(FLUX), "{sent}");
        let lost = Ledger(vec![(NodeId(1), JobRecordId(7))]);
        let repeated = start()
            .check(&nodes[0], FREE, &lost)
            .unwrap_err()
            .to_string();
        assert!(repeated.contains("Job 7"), "{repeated}");
    }

    /// The first Job of a Node failed, and a dearer Endpoint is to take over.
    #[test]
    fn a_stand_in_is_held_to_all_of_what_the_run_costs() {
        let none = Ledger(Vec::new());
        let nodes = [node(1, KLING, exactly(40)), node(2, KLING, exactly(30))];
        let dearer = |cents| DagNode {
            cost: Some(exactly(cents)),
            ..nodes[0].clone()
        };
        let start = |accepted| admitted(&nodes, &[], &none, accepted).unwrap();

        let run = start(RunAcceptance::default());
        assert_eq!(run.check(&nodes[0], FREE, &none), Ok(()));
        let refused = |run: &Clearance, cents, paid| {
            let refusal = run.check(&dearer(cents), paid, &none).unwrap_err();
            let Refusal::Needs { new_cost, needs } = refusal else {
                panic!("the ledger can be read");
            };
            (new_cost, needs)
        };
        // Alone it is below the threshold of $1.00, and the Run isn't.
        let above = |cents| {
            vec![RunNeed::Cost {
                above: Usd::from_cents(cents),
            }]
        };
        assert_eq!(refused(&run, 71, FREE), (exactly(101), above(100)));
        assert_eq!(refused(&run, 31, exactly(40)), (exactly(101), above(100)));
        assert_eq!(
            run.check(&dearer(70), FREE, &none),
            Ok(()),
            "it cost nothing"
        );
        assert_eq!(run.check(&dearer(30), exactly(40), &none), Ok(()));
        run.settle(nodes[0].key, exactly(40));
        assert_eq!(run.check(&node(3, KLING, exactly(30)), FREE, &none), Ok(()));

        let run = start(RunAcceptance {
            max_cost_usd: Some(Usd::from_cents(80)),
            ..RunAcceptance::default()
        });
        assert_eq!(refused(&run, 51, FREE), (exactly(81), above(80)));
        assert_eq!(run.check(&dearer(50), FREE, &none), Ok(()));
    }

    /// One Node was given another request since, and one now makes the same
    /// as it did; or two make the same, and either may come first.
    #[test]
    fn whatever_was_listed_and_accepted_holds_for_every_node_that_needs_it() {
        let twin = |id| DagNode {
            key: CacheKey(BlobHash::of(b"the same")),
            ..node(id, KLING, at_least(1))
        };
        let lost = |id| (NodeId(id), JobRecordId(7));
        let ledger = Ledger(vec![lost(1), lost(2)]);
        let apart = [node(1, KLING, exactly(1)), node(2, KLING, exactly(1))];
        for nodes in [apart, [twin(1), twin(2)]] {
            let refused = admitted(&nodes, &[], &ledger, RunAcceptance::default());
            let (_, needs) = refused.unwrap_err();

            let run = admitted(&nodes, &[], &ledger, agreeing_to(&needs)).unwrap();

            for node in nodes.iter().rev() {
                assert_eq!(run.check(node, FREE, &ledger), Ok(()), "{:?}", node.id);
            }
        }
    }

    #[test]
    fn only_consents_the_run_uses_are_new() {
        let nodes = [with_media(1, KLING)];
        let accepted = agreeing_to(&[consent(FLUX), consent(KLING)]);

        let run = admitted(&nodes, &[], &Ledger(Vec::new()), accepted).unwrap();

        let to_kling = BTreeSet::from([EndpointId(KLING.to_owned())]);
        assert_eq!(run.new_consents().media, to_kling);
    }

    #[test]
    fn needs_are_tagged_on_the_wire_and_an_acceptance_may_leave_out_anything() {
        let needs = [
            RunNeed::Cost {
                above: Usd::from_cents(100),
            },
            RunNeed::OpenCost { node: NodeId(3) },
            consent(KLING),
            RunNeed::RepeatUnknownJob {
                node: NodeId(3),
                job: JobRecordId(7),
            },
        ];

        assert_eq!(
            serde_json::to_value(&needs).unwrap(),
            serde_json::json!([
                { "need": "cost", "above": "1.00" },
                { "need": "open_cost", "node": 3 },
                { "need": "media_consent", "endpoint": "fal/kling" },
                { "need": "repeat_unknown_job", "node": 3, "job": 7 },
            ])
        );
        let read = |json| serde_json::from_value::<RunAcceptance>(json).unwrap();
        assert_eq!(read(serde_json::json!({})), RunAcceptance::default());
        assert_eq!(
            read(serde_json::json!({ "max_cost_usd": "0.50" })),
            at_most(50)
        );
    }
}
