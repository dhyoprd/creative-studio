//! The Characters of a generation Node: which it asks for, in order, and which
//! of their images the Endpoint chosen gets, as compile says.

use egui::{RichText, Ui};
use studio_core::{Character, CharacterId, DagCharacter, DagNode, DagReference, Project};

use crate::characters::Target;
use crate::legible::{self, aside};
use crate::rows::action;

/// What the user wants of a Node's Characters.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// These, in this order.
    pub(super) set: Option<Vec<CharacterId>>,
    /// To see to the project's Characters.
    pub(super) panel: Option<Target>,
}

/// Draws the Characters `cast` of a Node. `routed` is what compile made of the Node, if it compiles.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    cast: &[CharacterId],
    routed: Option<&DagNode>,
) -> Outcome {
    let mut out = Outcome::default();
    let known = |id: CharacterId| project.characters.iter().find(|c| c.id == id);
    for (index, &id) in cast.iter().enumerate() {
        let character = known(id);
        let name = character.map_or_else(|| format!("Character {id}"), |c| c.name.clone());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&name).strong());
            if index > 0 && action(ui, "Earlier", &format!("Move {name} earlier")).clicked() {
                let mut cast = cast.to_vec();
                cast.swap(index - 1, index);
                out.set = Some(cast);
            }
            if action(ui, "Remove", &format!("Remove {name} from this Node")).clicked() {
                let others = cast.iter().copied().filter(|other| *other != id);
                out.set = Some(others.collect());
            }
        });
        let sent = routed.and_then(|node| node.characters.iter().find(|c| c.character == id));
        match (character, sent) {
            (None, _) => {
                let gone = "It was deleted. Remove it here, or undo that.";
                ui.colored_label(legible::error(ui.visuals()), gone);
            }
            (Some(character), _) if character.references.is_empty() => {
                let bare = format!("{name} has no images yet, so nobody can recognise them.");
                ui.colored_label(legible::error(ui.visuals()), bare);
                if action(ui, "Add images…", &format!("Add images of {name}")).clicked() {
                    out.panel = Some(Target::Character(id));
                }
            }
            (Some(_), Some(sent)) => images(ui, project, sent),
            (Some(_), None) => {}
        }
    }
    let others = || project.characters.iter().filter(|c| !cast.contains(&c.id));
    if project.characters.is_empty() {
        ui.weak("The project has no Characters yet.");
        if ui.button("Create one…").clicked() {
            out.panel = Some(Target::Cast);
        }
    } else if others().next().is_some()
        && let Some(added) = menu(ui, others())
    {
        out.set = Some(cast.iter().copied().chain([added]).collect());
    }
    out
}

/// Which images of a Character are sent, and which are not.
fn images(ui: &mut Ui, project: &Project, character: &DagCharacter) {
    let names = |references: &[DagReference]| {
        let names = references.iter().map(|reference| {
            let assets = &mut project.assets.iter();
            let asset = assets.find(|asset| asset.id == reference.asset);
            asset.map_or_else(|| "an image".to_owned(), |asset| asset.name.clone())
        });
        names.collect::<Vec<_>>().join(", ")
    };
    if !character.sent.is_empty() {
        aside(ui, format!("Sent: {}", names(&character.sent)));
    }
    if !character.left_out.is_empty() {
        let text = format!(
            "Left out, as the Endpoint has no room: {}",
            names(&character.left_out)
        );
        ui.colored_label(legible::warning(ui.visuals()), text);
    }
}

/// The menu of the Characters that the Node doesn't ask for yet. Returns the
/// one picked.
fn menu<'a>(ui: &mut Ui, others: impl Iterator<Item = &'a Character>) -> Option<CharacterId> {
    let mut picked = None;
    ui.menu_button("Add a Character", |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for character in others {
                if ui.button(&character.name).clicked() {
                    picked = Some(character.id);
                }
            }
        });
    });
    picked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;

    #[test]
    fn every_text_is_legible() {
        let mut project = project();
        let cast = [CharacterId(1), CharacterId(2)];
        assert_legible_everywhere(|ui| {
            show(ui, &project, &[], None);
        });
        project.characters = vec![Character {
            voice: None,
            id: CharacterId(1),
            name: "Ana".to_owned(),
            references: Vec::new(),
        }];
        assert_legible_everywhere(|ui| {
            show(ui, &project, &cast, None);
        });
    }
}
