//! Who a Node speaks as: the menu of the project's Voices and of the
//! Characters that have one, and how the Endpoint chosen is told, as compile
//! says.

use egui::accesskit::Role;
use egui::{Ui, WidgetInfo};
use studio_core::{
    CompileError, DagVoiceReference, LimitUnmet, NodeId, Project, RejectionReason, ToldVoice,
    VoiceChoice, VoiceGap,
};

use crate::characters::Target;
use crate::compiled::Compiled;
use crate::legible::{self, aside};
use crate::words::{part, sentence};

/// What the user wants of who speaks.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) picked: Option<VoiceChoice>,
    /// What to see to, for anybody to speak.
    pub(super) panel: Option<Target>,
}

/// Draws the menu of who `node` speaks as, and why they can't if that is so.
/// `compiled` is what compile said of its graph.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    node: NodeId,
    label: &str,
    current: Option<VoiceChoice>,
    compiled: Option<&Compiled>,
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
    let errors = compiled.map_or(Vec::new(), |compiled| compiled.errors_of(node));
    for Mute { why, help } in errors.iter().filter_map(|error| Mute::of(project, error)) {
        for why in why {
            ui.colored_label(legible::error(ui.visuals()), why);
        }
        if let Some((text, target)) = help
            && ui.button(text).clicked()
        {
            out.panel = Some(target);
        }
    }
    let routed = compiled.and_then(|compiled| compiled.node(node));
    if let Some(voice) = routed.and_then(|node| node.voice.as_ref()) {
        told(ui, project, &voice.told);
    }
    out
}

/// Whether [`show`] says all of `error`.
pub(super) fn is_said(error: &CompileError) -> bool {
    matches!(
        error,
        CompileError::NoVoiceChosen { .. }
            | CompileError::CharacterWithoutVoice { .. }
            | CompileError::VoiceWithoutSound { .. }
    )
}

/// Why nobody can speak, in sentences, and the button that leads to what helps.
#[derive(Debug, PartialEq)]
struct Mute {
    why: Vec<String>,
    help: Option<(&'static str, Target)>,
}

impl Mute {
    /// What `error` says of who speaks, if anything.
    fn of(project: &Project, error: &CompileError) -> Option<Mute> {
        let (why, help) = match error {
            CompileError::NoVoiceChosen { .. } if project.voices.is_empty() => (
                "Nobody can speak yet: the project has no Voices.".to_owned(),
                Some(("Create a Voice…", Target::Voices)),
            ),
            CompileError::NoVoiceChosen { .. } => ("Choose who speaks.".to_owned(), None),
            CompileError::CharacterWithoutVoice {
                character, name, ..
            } => (
                format!("{name} has no Voice to speak in."),
                Some(("Give them one…", Target::Character(*character))),
            ),
            CompileError::VoiceWithoutSound { voice, name, .. } => (
                format!(
                    "Nothing says yet what the Voice {name} sounds like. A recording does, or a \
                     ready-made voice."
                ),
                Some(("Add a recording…", Target::Voice(*voice))),
            ),
            _ => return Mute::everywhere(error.rejected().iter().map(|r| &r.reason)),
        };
        Some(Mute {
            why: vec![why],
            help,
        })
    }

    /// What keeps Endpoints from speaking in a Voice, each thing once.
    fn everywhere<'a>(reasons: impl Iterator<Item = &'a RejectionReason>) -> Option<Mute> {
        let mut why: Vec<String> = Vec::new();
        let mut of = None;
        for reason in reasons {
            let RejectionReason::LimitUnmet {
                unmet:
                    LimitUnmet::Voice {
                        voice,
                        name,
                        why: gap,
                    },
            } = reason
            else {
                continue;
            };
            of = Some((*voice, name));
            let said = format!("• {}{}", sentence(&gap.to_string()), remedy(gap));
            if !why.contains(&said) {
                why.push(said);
            }
        }
        let (voice, name) = of?;
        why.insert(0, format!("Here is why Endpoints can't speak as {name}:"));
        Some(Mute {
            why,
            help: Some(("See to the Voice…", Target::Voice(voice))),
        })
    }
}

/// What would have an Endpoint with this `gap` speak, if its own words don't say.
fn remedy(gap: &VoiceGap) -> &'static str {
    match gap {
        VoiceGap::NotBound => " Choose one for it, or clone it.",
        VoiceGap::NoReferences => " Add one.",
        VoiceGap::Neither => " Choose one of them, or add a recording.",
        VoiceGap::ReferenceTooShort { .. } | VoiceGap::ReferencesTooShort { .. } => {
            " Add a longer one."
        }
        VoiceGap::ReferenceTooLong { .. } | VoiceGap::CloneAbsent { .. } | VoiceGap::OtherVoice => {
            ""
        }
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
            let name = asset.map_or("a recording", |asset| asset.name.as_str());
            match reference.range {
                Some(range) => format!("{name} ({})", part(range)),
                None => name.to_owned(),
            }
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
