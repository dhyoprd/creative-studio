//! Which Shots and Cues use a Character: those with a Node that asks for it.

use egui::Ui;
use studio_core::{CharacterId, NodeId, Owned, Owner, ParamValue, Project};

use crate::rows::action;
use crate::selection::Selection;
use crate::words::full_name;

/// Each Shot and Cue of `project` that uses `character`, and the first Node that
/// does.
pub(super) fn of(
    project: &Project,
    character: CharacterId,
) -> impl Iterator<Item = (Owned<'_>, NodeId)> {
    let shots = project.storyboard.shots().map(|shot| Owner::Shot(shot.id));
    let owners = shots.chain(project.cues.iter().map(|cue| Owner::Cue(cue.id)));
    let owned = owners.filter_map(|owner| project.owned(owner).ok());
    owned.filter_map(move |owned| {
        let node = owned.graph.nodes.iter().find(|node| {
            let mut params = node.params.values();
            params.any(
                |value| matches!(value, ParamValue::Characters(cast) if cast.contains(&character)),
            )
        })?;
        Some((owned, node.id))
    })
}

/// The names of the Shots and Cues, one a button that leads there. `name` is the
/// Character's.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    character: CharacterId,
    name: &str,
) -> Option<Selection> {
    let mut to = None;
    let mut uses = of(project, character).peekable();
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
