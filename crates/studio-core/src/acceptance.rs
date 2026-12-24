//! Run acceptance: what a Run needs its user to agree to before it starts,
//! and what they agreed to. A Run that would spend above the project's
//! threshold, send the user's media somewhere for the first time or repeat a
//! Job that may already have been billed is refused once, with everything it
//! needs, and the client sends it again with a [`RunAcceptance`].
//!
//! The same rules hold for each Job as it is about to be submitted, because
//! what a Run was let start on can change under it: a cached result turns out
//! to be damaged, or the Run that was making one fails. See [`Clearance`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compile::{CacheKey, DagNode, ExecutionDag};
use crate::error::Error;
use crate::graph::NodeId;
use crate::ledger::JobRecordId;
use crate::money::Usd;
use crate::pricing::Estimate;
use crate::providers::EndpointId;
use crate::reuse::Reuse;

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
    /// `endpoint`, which isn't on this machine, would be sent the user's
    /// media for the first time: images, video or audio that they imported,
    /// or that was made from such. Agreeing is remembered for this user, in
    /// every project.
    MediaConsent { endpoint: EndpointId },
    /// `node` was given to a Provider before as `job`, whose fate is unknown:
    /// it may have been billed, and a Run submits another. One that was
    /// dismissed asks nothing.
    RepeatUnknownJob { node: NodeId, job: JobRecordId },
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
            format!("what Node {node} will cost can't be known beforehand")
        }
        RunNeed::MediaConsent { endpoint } => {
            format!("it would send your media to {endpoint} for the first time")
        }
        RunNeed::RepeatUnknownJob { node, job } => format!(
            "it would submit Node {node} again, whose Job {job} may already have been billed"
        ),
    });
    words.collect::<Vec<_>>().join("; ")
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
    /// The Endpoints that may be sent the user's media since an earlier Run.
    consented: BTreeSet<EndpointId>,
}

impl Terms {
    pub(crate) fn new(
        threshold: Usd,
        accepted: RunAcceptance,
        consented: BTreeSet<EndpointId>,
    ) -> Terms {
        Terms {
            threshold,
            accepted,
            consented,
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
        let submitted = reuse.missing(dag);
        let new_cost = reuse.new_cost;
        let needs = self.needs(&submitted, new_cost, unknown)?;
        if !self.unmet(&needs, new_cost).is_empty() {
            return Err(Error::AcceptanceRequired { new_cost, needs });
        }
        let new_consents = needs
            .into_iter()
            .filter_map(|need| match need {
                RunNeed::MediaConsent { endpoint } => Some(endpoint),
                _ => None,
            })
            .collect();
        Ok(Clearance {
            terms: self,
            new_consents,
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
            if node.cost.is_some_and(|cost| cost.minimum) {
                need(RunNeed::OpenCost { node: node.id });
            }
        }
        for node in nodes {
            if let Some(endpoint) = &node.endpoint
                && node.takes_user_media
                && !endpoint.local
                && !self.consented.contains(&endpoint.id)
            {
                let endpoint = endpoint.id.clone();
                need(RunNeed::MediaConsent { endpoint });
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
    new_consents: Vec<EndpointId>,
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
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Needs { new_cost, needs } => f.write_str(&in_words(*new_cost, needs)),
            Refusal::Unreadable(error) => write!(f, "cannot read the Job ledger: {error}"),
        }
    }
}

impl Clearance {
    /// The Endpoints the Run was let send the user's media to for the first
    /// time.
    pub(crate) fn new_consents(&self) -> &[EndpointId] {
        &self.new_consents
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
    use super::*;

    /// What no Job has cost yet.
    const FREE: Estimate = Estimate::exactly(Usd::ZERO);
    use crate::blobs::BlobHash;
    use crate::model::Revision;
    use crate::node_types::{NodeTypeId, NodeVersion};
    use crate::providers::EndpointDescriptor;
    use crate::reuse::Standing;
    use crate::storyboard::ShotId;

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
            id: NodeId(id),
            node_type: NodeTypeId::new("any"),
            version: NodeVersion::Native(1),
            params: Default::default(),
            assets: Default::default(),
            seed: 0,
            endpoint: Some(EndpointDescriptor::new(endpoint, "fal", "any", "1", &[])),
            cost: Some(cost),
            takes_user_media: false,
            makes_user_media: false,
            warnings: Vec::new(),
            rejected: Vec::new(),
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
        let dag = ExecutionDag {
            shot: ShotId(1),
            revision: Revision(1),
            nodes: nodes.to_vec(),
            cost: Estimate::default(),
            est_cost_usd: 0.0,
        };
        let reuse = Reuse::of(&dag, |node| match cached.contains(&node.id.0) {
            true => Standing::Cached,
            false => Standing::Missing,
        });
        let terms = Terms::new(Usd::from_cents(100), accepted, BTreeSet::new());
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

        assert_eq!(run.new_consents(), [EndpointId(KLING.to_owned())]);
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
