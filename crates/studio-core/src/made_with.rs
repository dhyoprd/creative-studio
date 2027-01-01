//! What media was made with, which says what may be done with it. It stays
//! with the media wherever that is kept: in the cache, and on the Asset that
//! a Take makes of it and on whatever is made from that one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
    pub(crate) fn now(endpoint: &EndpointDescriptor) -> MadeWith {
        MadeWith::Endpoint {
            endpoint: endpoint.id.clone(),
            output_rights: endpoint.output_rights,
            usage_terms: endpoint.usage_terms.clone(),
        }
    }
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
