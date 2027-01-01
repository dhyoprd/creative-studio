//! Which Shots and Cues use a Character or a Voice: those with a Node that asks
//! for it.

use egui::Ui;
use studio_core::{CharacterId, NodeId, Owned, Owner, ParamValue, Project, VoiceChoice};

use crate::rows::action;
use crate::selection::Selection;
use crate::words::full_name;

/// Who a Node may ask for by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Somebody {
    /// To be seen, or to speak.
    Character(CharacterId),
    /// To speak as.
    SpeaksAs(VoiceChoice),
}

impl Somebody {
    fn is_asked_for_by(self, value: &ParamValue) -> bool {
        match (self, value) {
            (Somebody::Character(id), ParamValue::Characters(cast)) => cast.contains(&id),
            (Somebody::Character(id), ParamValue::Voice(choice)) => {
                *choice == Some(VoiceChoice::Character(id))
            }
            (Somebody::SpeaksAs(asked), ParamValue::Voice(choice)) => *choice == Some(asked),
            _ => false,
        }
    }
}

/// Each Shot and Cue of `project` that uses `anybody` of these, and the first Node
/// that does.
pub(super) fn of<'a>(
    project: &'a Project,
    anybody: &'a [Somebody],
) -> impl Iterator<Item = (Owned<'a>, NodeId)> {
    let shots = project.storyboard.shots().map(|shot| Owner::Shot(shot.id));
    let owners = shots.chain(project.cues.iter().map(|cue| Owner::Cue(cue.id)));
    let owned = owners.filter_map(|owner| project.owned(owner).ok());
    owned.filter_map(move |owned| {
        let node = owned.graph.nodes.iter().find(|node| {
            let mut params = node.params.values();
            params.any(|value| anybody.iter().any(|one| one.is_asked_for_by(value)))
        })?;
        Some((owned, node.id))
    })
}

/// The names of the Shots and Cues, one a button that leads there. `name` is what
/// `anybody` of these goes by here.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    anybody: &[Somebody],
    name: &str,
) -> Option<Selection> {
    let mut to = None;
    let mut uses = of(project, anybody).peekable();
    if uses.peek().is_none() {
        ui.weak("No Shot or Cue uses it yet.");
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        ui.weak("Used in");
        for (owned, node) in uses {
            let owner = owned.owner;
            let of = full_name(project, owner).unwrap_or_default();
            let label = format!("Go to {of}, which uses “{name}”");
            if action(ui, owned.name, &label).clicked() {
                to = Some(Selection::Node { owner, node });
            }
        }
    });
    to
}
