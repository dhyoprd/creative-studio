//! What a Node Graph, and the Runs and Takes it leads to, belong to: a Shot
//! or a Cue (ADR-0026). Everything that is the same for both goes by the
//! [`Owner`], so there is one implementation of graphs, Runs and Takes.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::asset::Asset;
use crate::camera::Set;
use crate::cue::{self, CueId};
use crate::error::Error;
use crate::graph::NodeGraph;
use crate::model::Project;
use crate::run::NewTake;
use crate::storyboard::ShotId;
use crate::take::{Take, TakeId};

/// A Shot or a Cue, as the owner of a Node Graph and its Takes. On the wire it
/// is a `shot`, or else a `cue`, beside whatever is said about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Shot(ShotId),
    Cue(CueId),
}

impl<'de> Deserialize<'de> for Owner {
    /// Derived, it would take the first of the two and pass over the other.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Owner, D::Error> {
        if_any::deserialize(deserializer)?
            .ok_or_else(|| serde::de::Error::custom("missing field `shot` or `cue`"))
    }
}

/// An owner there may not be, for `#[serde(flatten, with = "if_any")]`. Serde's
/// own flattened `Option` reads an owner it can't make sense of as none.
pub(crate) mod if_any {
    use serde::Serializer;

    use super::*;

    /// How it is on the wire: at most one of the two.
    #[derive(Serialize, Deserialize, JsonSchema)]
    pub(crate) struct OwnerIfAny {
        /// The Shot, if it is of one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shot: Option<ShotId>,
        /// The Cue, if it is of one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cue: Option<CueId>,
    }

    pub(crate) fn serialize<S: Serializer>(
        owner: &Option<Owner>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let (shot, cue) = (owner.and_then(Owner::shot), owner.and_then(Owner::cue));
        OwnerIfAny { shot, cue }.serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Owner>, D::Error> {
        let OwnerIfAny { shot, cue } = OwnerIfAny::deserialize(deserializer)?;
        if shot.is_some() && cue.is_some() {
            let why = "it names both a `shot` and a `cue`";
            return Err(serde::de::Error::custom(why));
        }
        Ok(shot.map(Owner::Shot).or(cue.map(Owner::Cue)))
    }
}

impl Owner {
    /// The Shot, if it is one.
    pub fn shot(self) -> Option<ShotId> {
        match self {
            Owner::Shot(shot) => Some(shot),
            Owner::Cue(_) => None,
        }
    }

    /// The Cue, if it is one.
    pub fn cue(self) -> Option<CueId> {
        match self {
            Owner::Shot(_) => None,
            Owner::Cue(cue) => Some(cue),
        }
    }

    /// The error for one the project doesn't have.
    pub(crate) fn not_found(self) -> Error {
        match self {
            Owner::Shot(shot) => Error::ShotNotFound { shot },
            Owner::Cue(cue) => Error::CueNotFound { cue },
        }
    }
}

impl From<ShotId> for Owner {
    fn from(shot: ShotId) -> Owner {
        Owner::Shot(shot)
    }
}

impl From<CueId> for Owner {
    fn from(cue: CueId) -> Owner {
        Owner::Cue(cue)
    }
}

/// `Shot 3` or `Cue 4`.
impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Owner::Shot(shot) => write!(f, "Shot {shot}"),
            Owner::Cue(cue) => write!(f, "Cue {cue}"),
        }
    }
}

/// What a Shot and a Cue have in common.
#[derive(Debug, Clone, Copy)]
pub struct Owned<'a> {
    pub owner: Owner,
    pub name: &'a str,
    pub graph: &'a NodeGraph,
    /// Its 3D space. A Cue has none.
    pub set: Option<&'a Set>,
    /// Its Takes, oldest first.
    pub takes: &'a [Take],
    pub selected_take: Option<TakeId>,
}

/// The one of `takes` with id `take`.
pub(crate) fn find_take(takes: &[Take], take: TakeId) -> Option<&Take> {
    takes.iter().find(|t| t.id == take)
}

/// The same, to edit.
pub(crate) struct OwnedMut<'a> {
    pub(crate) graph: &'a mut NodeGraph,
    pub(crate) takes: &'a mut Vec<Take>,
    pub(crate) selected_take: &'a mut Option<TakeId>,
}

impl Project {
    /// What `owner` has, or the error that says it doesn't exist.
    pub fn owned(&self, owner: Owner) -> Result<Owned<'_>, Error> {
        match owner {
            Owner::Shot(shot) => {
                let shot = self.storyboard.shot(shot).ok_or(owner.not_found())?;
                Ok(Owned {
                    owner,
                    name: &shot.name,
                    graph: &shot.graph,
                    set: Some(&shot.set),
                    takes: &shot.takes,
                    selected_take: shot.selected_take,
                })
            }
            Owner::Cue(cue) => {
                let cue = self.cue(cue).ok_or(owner.not_found())?;
                Ok(Owned {
                    owner,
                    name: &cue.name,
                    graph: &cue.graph,
                    set: None,
                    takes: &cue.takes,
                    selected_take: cue.selected_take,
                })
            }
        }
    }

    /// What `owner` has, to edit, or the error that says it doesn't exist.
    pub(crate) fn owned_mut(&mut self, owner: Owner) -> Result<OwnedMut<'_>, Error> {
        match owner {
            Owner::Shot(shot) => {
                let shot = self.storyboard.shot_mut(shot)?;
                Ok(OwnedMut {
                    graph: &mut shot.graph,
                    takes: &mut shot.takes,
                    selected_take: &mut shot.selected_take,
                })
            }
            Owner::Cue(cue) => {
                let cue = cue::find(&mut self.cues, cue)?;
                Ok(OwnedMut {
                    graph: &mut cue.graph,
                    takes: &mut cue.takes,
                    selected_take: &mut cue.selected_take,
                })
            }
        }
    }

    /// The Node Graph of `owner`, to edit.
    pub(crate) fn graph_mut(&mut self, owner: Owner) -> Result<&mut NodeGraph, Error> {
        Ok(self.owned_mut(owner)?.graph)
    }

    /// Everything that owns a Node Graph.
    pub(crate) fn owners(&self) -> impl Iterator<Item = Owner> {
        let shots = self.storyboard.shots().map(|shot| Owner::Shot(shot.id));
        shots.chain(self.cues.iter().map(|cue| Owner::Cue(cue.id)))
    }

    /// Every Take, with whose it is.
    pub(crate) fn takes(&self) -> impl Iterator<Item = (Owner, &Take)> {
        let shots = self.storyboard.shots();
        let shots = shots.map(|shot| (Owner::Shot(shot.id), &shot.takes));
        let cues = self.cues.iter().map(|cue| (Owner::Cue(cue.id), &cue.takes));
        let all = shots.chain(cues);
        all.flat_map(|(owner, takes)| takes.iter().map(move |take| (owner, take)))
    }
}

impl<'a> Owned<'a> {
    /// The Take with id `take`.
    pub fn take(&self, take: TakeId) -> Option<&'a Take> {
        find_take(self.takes, take)
    }

    /// The Take that already holds exactly the media `made`, under the same
    /// keys and of the same Characters: the selected Take if it does, else
    /// the newest that does. `assets` are the project's, in id order.
    pub(crate) fn take_holding(&self, made: &NewTake, assets: &[Asset]) -> Option<TakeId> {
        let mut wanted: Vec<_> = made
            .media
            .iter()
            .map(|m| (m.key, m.made.media.blob))
            .collect();
        wanted.sort_unstable();
        let holds = |take: &&Take| {
            let mut held: Vec<_> = take
                .outputs
                .iter()
                .filter_map(|output| {
                    let at = assets.binary_search_by_key(&output.asset, |a| a.id).ok()?;
                    Some((output.key, assets[at].blob))
                })
                .collect();
            held.sort_unstable();
            held == wanted && take.characters == made.characters
        };
        let selected = self
            .takes
            .iter()
            .filter(|take| Some(take.id) == self.selected_take);
        selected
            .chain(self.takes.iter().rev())
            .find(holds)
            .map(|take| take.id)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Said {
        #[serde(flatten)]
        owner: Owner,
        node: u32,
    }

    #[test]
    fn an_owner_is_a_shot_or_a_cue_beside_what_is_said_of_it() {
        for (owner, wire) in [
            (Owner::Shot(ShotId(3)), json!({"shot": 3, "node": 1})),
            (Owner::Cue(CueId(4)), json!({"cue": 4, "node": 1})),
        ] {
            let said = Said { owner, node: 1 };
            assert_eq!(serde_json::to_value(&said).unwrap(), wire);
            assert_eq!(serde_json::from_value::<Said>(wire).unwrap(), said);
        }
    }

    #[test]
    fn naming_neither_or_both_is_refused_and_says_so() {
        let refused = |wire| {
            let read: Result<Said, _> = serde_json::from_value(wire);
            read.unwrap_err().to_string()
        };
        assert_eq!(refused(json!({"node": 1})), "missing field `shot` or `cue`");
        assert_eq!(
            refused(json!({"shot": 3, "cue": 4, "node": 1})),
            "it names both a `shot` and a `cue`"
        );
    }

    #[test]
    fn an_owner_there_may_not_be_is_none_only_if_neither_is_named() {
        #[derive(Debug, Serialize, Deserialize)]
        struct Said {
            #[serde(flatten, with = "if_any")]
            owner: Option<Owner>,
        }
        for (wire, owner) in [
            (json!({}), None),
            (json!({"shot": 3}), Some(Owner::Shot(ShotId(3)))),
            (json!({"cue": 4}), Some(Owner::Cue(CueId(4)))),
        ] {
            let said: Said = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(said.owner, owner);
            assert_eq!(serde_json::to_value(said).unwrap(), wire);
        }
        let null: Said = serde_json::from_value(json!({"shot": null})).unwrap();
        assert_eq!(null.owner, None);
        for damaged in [json!({"shot": 3, "cue": 4}), json!({"shot": "three"})] {
            assert!(serde_json::from_value::<Said>(damaged).is_err());
        }
    }
}
