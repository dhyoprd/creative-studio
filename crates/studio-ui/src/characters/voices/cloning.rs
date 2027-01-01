//! Having a Provider clone a Voice from its recordings: what it costs, what is
//! sent and on which terms, and how it goes.

use egui::{Button, Ui};
use studio_core::{
    Capability, EndpointDescriptor, Extent, MadeWith, Project, ProviderId, ReferenceLengths, Voice,
    VoiceId, VoiceReference,
};

use super::at_providers::AtProviders;
use super::{Shown, length, range};
use crate::characters::Outcome;
use crate::confirmation;
use crate::errands::Errand;
use crate::inspector::Endpoints;
use crate::jobs;
use crate::legible::{self, aside};
use crate::rows::action;
use crate::terms;
use crate::words::{ended, seconds, sentence};

/// How the clone of a Voice is coming along, by its Job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cloning {
    pub(crate) voice: VoiceId,
    pub(crate) provider: ProviderId,
    /// Where its Job stands, in a word or two.
    pub(crate) state: &'static str,
    /// What cancels it, unless that was asked for.
    pub(crate) cancel: Option<jobs::Ask>,
}

/// The recordings that `provider` is sent to clone `voice`, by name. `None` if
/// none of the `endpoints` is there to clone it.
pub(crate) fn recordings_sent(
    project: &Project,
    voice: VoiceId,
    provider: &ProviderId,
    endpoints: &Endpoints,
) -> Option<String> {
    let references = &project.voice(voice).ok()?.references;
    let mut cloners = endpoints.get(&Capability::VoiceClone)?.iter();
    let cloner = cloners.find(|endpoint| endpoint.provider == *provider)?;
    let (sent, _) = cloner.limits.speech.sent_of(references);
    Some(names(project, sent))
}

fn names(project: &Project, references: &[VoiceReference]) -> String {
    let name = |reference: &VoiceReference| {
        let asset = project.asset(reference.asset).ok();
        let name = asset.map_or("a recording that is gone", |asset| &asset.name);
        match reference.range {
            None => name.to_owned(),
            Some(_) => {
                let length = asset.and_then(length).unwrap_or_default();
                let part = range::in_words(reference.range, length);
                format!("{name} ({})", part.to_lowercase())
            }
        }
    };
    references.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// How long the recordings have to be for an Endpoint, if it says.
fn lengths(lengths: &ReferenceLengths) -> Option<String> {
    let each = match (lengths.shortest, lengths.longest) {
        (None, None) => None,
        (Some(least), None) => Some(format!("at least {} s", seconds(least))),
        (None, Some(most)) => Some(format!("at most {} s", seconds(most))),
        (Some(least), Some(most)) => Some(format!("{} s to {} s", seconds(least), seconds(most))),
    };
    let each = each.map(|length| format!("Each recording has to last {length}."));
    let together = lengths.shortest_together;
    let together = together.map(|least| {
        let least = seconds(least);
        format!("All of them together have to last at least {least} s.")
    });
    let both: Vec<_> = each.into_iter().chain(together).collect();
    (!both.is_empty()).then(|| both.join(" "))
}

/// Draws how `voice` is being cloned, or else who can do that.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    voice: &Voice,
    at: &AtProviders,
    shown: &Shown<'_>,
    out: &mut Outcome,
) {
    if let Some(going) = shown.going.iter().find(|going| going.voice == voice.id) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!("Cloning at {}: {}", going.provider.0, going.state));
            if let Some(cancel) = going.cancel {
                let label = format!("Cancel cloning “{}”", voice.name);
                if action(ui, "Cancel", &label).clicked() {
                    out.cancel = Some(cancel);
                }
            }
        });
        return;
    }
    let is_asked = shown.asked.contains(&voice.id);
    if let Some(why) = at.failure(voice.id).filter(|_| !is_asked) {
        let why = format!("It was not cloned: {}", sentence(why));
        ui.colored_label(legible::warning(ui.visuals()), why);
    }
    // Without one the recordings are asked for above.
    if voice.references.is_empty() {
        return;
    }
    for endpoint in shown.cloners() {
        ui.push_id(&endpoint.id, |ui| {
            if offer(ui, project, voice, endpoint, is_asked) {
                out.errand = Some(Errand::Clone {
                    voice: voice.id,
                    provider: endpoint.provider.clone(),
                });
            }
        });
    }
}

/// Draws what it takes to have `endpoint` clone `voice`. Returns whether the
/// user wants that.
fn offer(
    ui: &mut Ui,
    project: &Project,
    voice: &Voice,
    endpoint: &EndpointDescriptor,
    is_asked: bool,
) -> bool {
    let provider = &endpoint.provider.0;
    let clicked = ui
        .horizontal(|ui| {
            let button = Button::new(format!("Clone at {provider}…"));
            let button = ui.add_enabled(!is_asked, button);
            let label = format!("Clone “{}” at {provider}…", voice.name);
            button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !is_asked, &label));
            if is_asked {
                ui.spinner();
            }
            button.clicked()
        })
        .inner;
    let (sent, left_out) = endpoint.limits.speech.sent_of(&voice.references);
    let cost = endpoint.estimate(&Extent::default(), None);
    aside(
        ui,
        format!(
            "It makes a voice of its own from the recordings, in your account there, for {}. \
             Sent: {}",
            confirmation::words(cost),
            ended(&names(project, sent))
        ),
    );
    if !left_out.is_empty() {
        let left_out = names(project, left_out);
        aside(
            ui,
            format!(
                "Left out, as it takes {} at most: {}",
                sent.len(),
                ended(&left_out)
            ),
        );
    }
    if let Some(lengths) = lengths(&endpoint.limits.speech.reference_lengths) {
        aside(ui, lengths);
    }
    let made_with = MadeWith::now(endpoint);
    terms::briefly(ui, "clone", &[&made_with]);
    clicked
}
