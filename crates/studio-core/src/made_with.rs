//! What media was made with, which says what may be done with it. It stays
//! with the media wherever that is kept: in the cache, and on the Asset that
//! a Take makes of it and on whatever is made from that one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compile::{DagNode, ExecutionDag};
use crate::fallback::Fallbacks;
use crate::graph::NodeId;
use crate::providers::{EndpointDescriptor, EndpointId, OutputRights, UsageTerms};

/// One Endpoint whose Job made media, or something that the media was made
/// from, and what it allowed at the time. What it allows later changes
/// nothing here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MadeWith {
    Endpoint {
        /// The one the Job ran on, which after a fallback isn't the one
        /// compiled.
        endpoint: EndpointId,
        /// What its Model's licence allowed. `None` if nobody had checked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_rights: Option<OutputRights>,
        /// What its Provider's terms allowed. `None` if nobody had checked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage_terms: Option<UsageTerms>,
    },
    /// It was made before any of this was kept.
    Unrecorded,
}

impl MadeWith {
    /// What the output of `endpoint` is made with now.
    pub fn now(endpoint: &EndpointDescriptor) -> MadeWith {
        MadeWith::Endpoint {
            endpoint: endpoint.id.clone(),
            output_rights: endpoint.output_rights,
            usage_terms: endpoint.usage_terms.clone(),
        }
    }

    fn is_by(&self, id: &EndpointId) -> bool {
        matches!(self, MadeWith::Endpoint { endpoint, .. } if endpoint == id)
    }
}

/// What the outputs of one Node were made with, over every Node behind it.
pub(crate) struct Behind<'a> {
    pub(crate) dag: &'a ExecutionDag,
    /// The fallbacks behind those outputs, which say where each Job ran.
    pub(crate) fallbacks: &'a Fallbacks,
    /// Every Endpoint there is now.
    pub(crate) endpoints: &'a [EndpointDescriptor],
}

impl Behind<'_> {
    /// What those of `node` were made with, and the Assets that the Nodes
    /// behind it were given. `record_of` is what the cache has on record of a
    /// Node's own Job: nothing, or that nobody recorded it. It may be of
    /// another Job than the one these outputs were made from, as an Endpoint
    /// that stands in makes its results under the same key.
    pub(crate) fn made_with(
        &self,
        node: NodeId,
        record_of: impl Fn(&DagNode) -> Option<Option<MadeWith>>,
    ) -> Vec<MadeWith> {
        let mut all = Vec::new();
        for behind in self.dag.behind(|wanted| wanted.id == node) {
            all.extend(behind.made_from.iter().cloned());
            if let Some(chosen) = &behind.endpoint {
                all.push(self.job(behind, chosen, record_of(behind)));
            }
        }
        each_once(&all)
    }

    fn job(
        &self,
        node: &DagNode,
        chosen: &EndpointDescriptor,
        record: Option<Option<MadeWith>>,
    ) -> MadeWith {
        let fallback = self.fallbacks.get(&node.key);
        let ran_on = fallback.map_or(&chosen.id, |fallback| &fallback.ran_on);
        match record {
            // From before this was kept.
            Some(None | Some(MadeWith::Unrecorded)) => return MadeWith::Unrecorded,
            Some(Some(record)) if record.is_by(ran_on) => return record,
            _ => {}
        }
        let mut known = std::iter::once(chosen).chain(self.endpoints);
        match known.find(|known| known.id == *ran_on) {
            Some(known) => MadeWith::now(known),
            None => MadeWith::Endpoint {
                endpoint: ran_on.clone(),
                output_rights: None,
                usage_terms: None,
            },
        }
    }
}

/// Whether both are of the same Endpoints on the same terms, in whatever order.
pub(crate) fn are_the_same(some: &[MadeWith], others: &[MadeWith]) -> bool {
    let all_in = |some: &[MadeWith], others: &[MadeWith]| some.iter().all(|m| others.contains(m));
    all_in(some, others) && all_in(others, some)
}

/// Each of `all` once, in the order of the first.
pub(crate) fn each_once<'a>(all: impl IntoIterator<Item = &'a MadeWith>) -> Vec<MadeWith> {
    let mut each: Vec<MadeWith> = Vec::new();
    for made_with in all {
        if !each.contains(made_with) {
            each.push(made_with.clone());
        }
    }
    each
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::compile::CacheKey;
    use crate::fallback::Fallback;
    use crate::model::Revision;
    use crate::pricing::Estimate;
    use crate::storyboard::ShotId;

    fn endpoint(id: &str) -> EndpointDescriptor {
        EndpointDescriptor::new(id, "fal", "any", "1", &[])
    }

    fn by(id: &str, output_rights: Option<OutputRights>) -> MadeWith {
        MadeWith::Endpoint {
            endpoint: EndpointId(id.to_owned()),
            output_rights,
            usage_terms: None,
        }
    }

    /// What a Node's outputs were made with that was to run on `chosen`, and
    /// did on `ran_on` if that is another, by `record`.
    fn made_with(ran_on: &str, record: Option<Option<MadeWith>>) -> MadeWith {
        let chosen = endpoint("chosen");
        let key = CacheKey(BlobHash::of(b"still"));
        let node = DagNode::outside_a_graph("any", chosen.clone(), Estimate::default(), key);
        let id = node.id;
        let dag = ExecutionDag {
            owner: ShotId(1).into(),
            revision: Revision(1),
            nodes: vec![node],
            cost: Estimate::default(),
            est_cost_usd: 0.0,
        };
        let fallback = Fallback {
            chosen: chosen.id.clone(),
            ran_on: EndpointId(ran_on.to_owned()),
            other_model: None,
            tried: Vec::new(),
            changed: Vec::new(),
            camera: None,
            references: None,
            voice_references: None,
        };
        let stood_in = (*ran_on != *chosen.id.0).then_some((key, fallback));
        let behind = Behind {
            dag: &dag,
            fallbacks: &stood_in.into_iter().collect(),
            endpoints: &[endpoint("stand-in")],
        };
        let [only] = &behind.made_with(id, |_| record.clone())[..] else {
            panic!("expected one");
        };
        only.clone()
    }

    /// A result of the Endpoint that stood in and one of the chosen share a
    /// key, so the cache may have on record either.
    #[test]
    fn a_record_counts_only_if_it_is_of_the_job_that_made_it() {
        let then = Some(OutputRights::NonCommercial);
        let of = |id| Some(Some(by(id, then)));
        assert_eq!(made_with("chosen", of("chosen")), by("chosen", then));
        assert_eq!(made_with("stand-in", of("stand-in")), by("stand-in", then));
        assert_eq!(made_with("stand-in", of("chosen")), by("stand-in", None));
        assert_eq!(made_with("chosen", of("stand-in")), by("chosen", None));
    }

    #[test]
    fn without_a_record_it_is_the_endpoint_that_it_ran_on() {
        assert_eq!(made_with("chosen", None), by("chosen", None));
        assert_eq!(made_with("stand-in", None), by("stand-in", None));
        assert_eq!(made_with("gone", None), by("gone", None));
        assert_eq!(made_with("chosen", Some(None)), MadeWith::Unrecorded);
    }

    #[test]
    fn the_order_of_endpoints_makes_no_difference() {
        let [a, b] = ["a", "b"].map(|id| by(id, None));
        let (ab, ba) = ([a.clone(), b.clone()], [b, a.clone()]);
        assert!(are_the_same(&ab, &ba));
        assert!(!are_the_same(&ab, &[a]));
        assert!(!are_the_same(&[], &ab));
    }
}
