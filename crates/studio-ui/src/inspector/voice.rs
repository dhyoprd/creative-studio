//! Who a Node speaks as: the menu of the project's Voices and of the
//! Characters that have one, and how the Endpoint chosen is told, as compile
//! says.

use egui::accesskit::Role;
use egui::{Ui, WidgetInfo};
use studio_core::{DagNode, DagVoiceReference, NodeId, Project, ToldVoice, VoiceChoice};

use crate::legible::{self, aside};

/// What the user wants of who speaks.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) picked: Option<VoiceChoice>,
    /// To see to the project's Voices.
    pub(super) panel: bool,
}

/// Draws the menu of who `node` speaks as, and why they can't if that is so.
/// `routed` is what compile made of the Node, if it compiles.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    node: NodeId,
    label: &str,
    current: Option<VoiceChoice>,
    routed: Option<&DagNode>,
) -> Outcome {
    let shown = current.map(|choice| name(project, choice));
    let is_gone = matches!(shown, Some(None));
    let shown = shown.map_or("Nobody yet".to_owned(), |name| {
        name.unwrap_or_else(|| "Deleted".to_owned())
    });
    let mut out = Outcome::default();
    let menu = egui::ComboBox::from_id_salt(("voice", node))
        .selected_text(shown)
        .show_ui(ui, |ui| {
            let characters = project.characters.iter().filter(|c| c.voice.is_some());
            let characters = characters.map(|c| VoiceChoice::Character(c.id));
            let voices = project.voices.iter().map(|v| VoiceChoice::Voice(v.id));
            let mut offered = characters.chain(voices).peekable();
            if offered.peek().is_none() {
                ui.weak("The project has no Voices");
            }
            for choice in offered {
                let name = name(project, choice).unwrap_or_default();
                let item = ui.selectable_label(Some(choice) == current, &name);
                let label = format!("Speak as {name}");
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.clone()));
                if item.clicked() && Some(choice) != current {
                    out.picked = Some(choice);
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    if is_gone {
        let gone = "Whoever spoke here was deleted. Choose another, or undo that.";
        ui.colored_label(legible::error(ui.visuals()), gone);
    }
    let missing = match current {
        None if project.voices.is_empty() => Some(Missing {
            why: "Nobody can speak yet: the project has no Voices.".to_owned(),
            help: "Create a Voice…",
        }),
        None => None,
        Some(choice) => Missing::of(project, choice),
    };
    if let Some(Missing { why, help }) = missing {
        ui.colored_label(legible::error(ui.visuals()), why);
        out.panel = ui.button(help).clicked();
    }
    if let Some(voice) = routed.and_then(|node| node.voice.as_ref()) {
        told(ui, project, &voice.told);
    }
    out
}

/// What somebody lacks to speak anywhere, and the button that leads to it.
#[derive(Debug, PartialEq)]
struct Missing {
    why: String,
    help: &'static str,
}

impl Missing {
    fn of(project: &Project, choice: VoiceChoice) -> Option<Missing> {
        let voice = match choice {
            VoiceChoice::Voice(id) => id,
            VoiceChoice::Character(id) => {
                let character = project.characters.iter().find(|c| c.id == id)?;
                let Some(voice) = character.voice else {
                    return Some(Missing {
                        why: format!("{} has no Voice to speak in.", character.name),
                        help: "Give them one…",
                    });
                };
                voice
            }
        };
        let voice = project.voices.iter().find(|v| v.id == voice)?;
        let is_heard = !voice.references.is_empty() || !voice.bindings.is_empty();
        (!is_heard).then(|| Missing {
            why: format!(
                "Nothing says yet what the Voice {} sounds like. A recording does, or a \
                 ready-made voice.",
                voice.name
            ),
            help: "Add a recording…",
        })
    }
}

/// What the menu calls `choice`. `None` if there is no such one any more.
fn name(project: &Project, choice: VoiceChoice) -> Option<String> {
    match choice {
        VoiceChoice::Voice(id) => {
            let voice = project.voices.iter().find(|voice| voice.id == id)?;
            Some(format!("{} (Voice)", voice.name))
        }
        VoiceChoice::Character(id) => {
            let character = project.characters.iter().find(|c| c.id == id)?;
            Some(character.name.clone())
        }
    }
}

/// What the Endpoint is told of the Voice.
fn told(ui: &mut Ui, project: &Project, told: &ToldVoice) {
    let names = |references: &[DagVoiceReference]| {
        let names = references.iter().map(|reference| {
            let mut assets = project.assets.iter();
            let asset = assets.find(|asset| asset.id == reference.asset);
            asset.map_or("a recording", |asset| asset.name.as_str())
        });
        names.collect::<Vec<_>>().join(", ")
    };
    match told {
        ToldVoice::Bound { bound_to } => {
            let (id, provider) = (&bound_to.voice_id, &bound_to.provider.0);
            aside(ui, format!("In the voice {id} of {provider}"));
        }
        ToldVoice::References { sent, left_out } => {
            aside(ui, format!("Sent: {}", names(sent)));
            if !left_out.is_empty() {
                let text = format!("Left out, as the Endpoint has no room: {}", names(left_out));
                ui.colored_label(legible::warning(ui.visuals()), text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{
        AssetId, AudioSpec, BlobHash, MediaRef, MediaSpec, ProviderId, ProviderVoice, Rational,
        VoiceId,
    };

    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;

    #[test]
    fn every_text_is_legible() {
        let project = project();
        let nobody = Some(VoiceChoice::Voice(VoiceId(9)));
        for choice in [None, nobody] {
            assert_legible_everywhere(|ui| {
                show(ui, &project, NodeId(1), "Param voice", choice, None);
            });
        }
        let reference = |id| DagVoiceReference {
            asset: AssetId(id),
            range: None,
            media: MediaRef {
                blob: BlobHash::of(b"mara"),
                spec: MediaSpec::Audio(AudioSpec {
                    codec: "pcm_s16le".to_owned(),
                    sample_rate: 48_000,
                    channels: 1,
                    duration: Rational::whole(10),
                }),
            },
        };
        let bound = ToldVoice::Bound {
            bound_to: ProviderVoice {
                provider: ProviderId("elevenlabs".to_owned()),
                set: None,
                voice_id: "mara".to_owned(),
            },
        };
        let by_sounds = ToldVoice::References {
            sent: vec![reference(1)],
            left_out: vec![reference(2)],
        };
        for way in [bound, by_sounds] {
            assert_legible_everywhere(|ui| told(ui, &project, &way));
        }
    }
}
