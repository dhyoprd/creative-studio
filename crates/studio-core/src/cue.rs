//! Cues: units of audio-only generation placed on the Timeline (ADR-0026), and
//! the rules for a project's list of them. Every operation either succeeds
//! whole or changes nothing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::graph::NodeGraph;
use crate::storyboard::{ShotId, Storyboard, check_name, insertion, out_of_range};
use crate::take::{Take, TakeId};

/// A Cue's id within its project. Like Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CueId(pub u64);

impl fmt::Display for CueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Audio of its own that belongs to no single Shot, such as Narration or music.
/// It owns exactly one Node Graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Cue {
    pub id: CueId,
    pub name: String,
    /// The Shots it goes with, in order and each once. It may have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchored_shots: Vec<ShotId>,
    pub graph: NodeGraph,
    /// Every Take its Runs yielded, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Take>,
    /// The Take Clips of this Cue follow, if it has any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_take: Option<TakeId>,
}

impl Cue {
    /// A new Cue owning one empty Node Graph, so it is editable at once.
    pub(crate) fn new(id: CueId, name: String) -> Cue {
        Cue {
            id,
            name,
            anchored_shots: Vec::new(),
            graph: NodeGraph::default(),
            takes: Vec::new(),
            selected_take: None,
        }
    }
}

/// Inserts `cue` at `index` among `cues`, or after the last.
pub(crate) fn insert(cues: &mut Vec<Cue>, cue: Cue, index: Option<usize>) -> Result<(), Error> {
    check_name("Cue", &cue.name)?;
    let index = insertion(index, cues.len(), "Cue")?;
    cues.insert(index, cue);
    Ok(())
}

/// Takes a Cue away, and says where it was.
pub(crate) fn remove(cues: &mut Vec<Cue>, id: CueId) -> Result<(Cue, usize), Error> {
    let index = position(cues, id)?;
    Ok((cues.remove(index), index))
}

/// Renames a Cue, returning its old name.
pub(crate) fn rename(cues: &mut [Cue], id: CueId, name: String) -> Result<String, Error> {
    check_name("Cue", &name)?;
    Ok(std::mem::replace(&mut find(cues, id)?.name, name))
}

/// Moves a Cue to `index` among the others, returning where it was.
pub(crate) fn reorder(cues: &mut Vec<Cue>, id: CueId, index: usize) -> Result<usize, Error> {
    let from = position(cues, id)?;
    if index >= cues.len() {
        return Err(out_of_range("Cue", index, cues.len() - 1));
    }
    let moved = cues.remove(from);
    cues.insert(index, moved);
    Ok(from)
}

/// Anchors a Cue to `shots`, each one of `storyboard`'s and named once, and
/// returns those it was anchored to.
pub(crate) fn anchor(
    cues: &mut [Cue],
    id: CueId,
    shots: Vec<ShotId>,
    storyboard: &Storyboard,
) -> Result<Vec<ShotId>, Error> {
    let cue = find(cues, id)?;
    for (index, &shot) in shots.iter().enumerate() {
        storyboard.shot(shot).ok_or(Error::ShotNotFound { shot })?;
        if shots[..index].contains(&shot) {
            return Err(Error::InvalidArgument {
                reason: format!("a Cue can't be anchored to Shot {shot} more than once"),
            });
        }
    }
    Ok(std::mem::replace(&mut cue.anchored_shots, shots))
}

pub(crate) fn find(cues: &mut [Cue], id: CueId) -> Result<&mut Cue, Error> {
    let index = position(cues, id)?;
    Ok(&mut cues[index])
}

fn position(cues: &[Cue], id: CueId) -> Result<usize, Error> {
    let index = cues.iter().position(|cue| cue.id == id);
    index.ok_or(Error::CueNotFound { cue: id })
}
