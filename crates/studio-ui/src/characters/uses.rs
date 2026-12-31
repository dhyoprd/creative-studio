//! Which Shots use a Character: those with a Node that asks for it.

use egui::Ui;
use studio_core::{CharacterId, NodeId, ParamValue, Project, Shot};

use crate::rows::action;
use crate::selection::Selection;

/// Each Shot of `project` that uses `character`, and the first Node that does.
pub(super) fn of(
    project: &Project,
    character: CharacterId,
) -> impl Iterator<Item = (&Shot, NodeId)> {
    project.storyboard.shots().filter_map(move |shot| {
        let node = shot.graph.nodes.iter().find(|node| {
            let mut params = node.params.values();
            params.any(
                |value| matches!(value, ParamValue::Characters(cast) if cast.contains(&character)),
            )
        })?;
        Some((shot, node.id))
    })
}

/// The names of the Shots, one a button that leads there. `name` is the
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
        ui.weak("No Shot uses it yet.");
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        ui.weak("Used in");
        for (shot, node) in uses {
            let label = format!("Go to Shot “{}”, which uses “{name}”", shot.name);
            if action(ui, &shot.name, &label).clicked() {
                to = Some(Selection::Node {
                    owner: shot.id.into(),
                    node,
                });
            }
        }
    });
    to
}
