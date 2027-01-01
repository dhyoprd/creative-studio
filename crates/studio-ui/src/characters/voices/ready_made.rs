//! The ready-made voices of the Providers, as far as they were asked for, and
//! the list that the user searches for one.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Align, Label, Layout, RichText, TextEdit, Ui};
use studio_core::api::{Command, Reply};
use studio_core::{Error, ProviderId, ProviderVoice, ReadyMadeVoice, Voice, VoiceId, VoiceMade};

use super::sample::{Hearing, Sample};
use crate::client::Ticket;
use crate::legible;
use crate::outside::{BRIEF, excerpt};
use crate::rows::{self, action, row};
use crate::words::sentence;

/// How many voices are in sight at once.
const IN_SIGHT: f32 = 6.0;

/// What is known of a Provider's ready-made voices.
#[derive(Debug)]
enum Listing {
    Asked(Ticket),
    Listed(Vec<ReadyMadeVoice>),
    /// There is none, for want of a Provider Key.
    NoKey,
    Refused(String),
}

#[derive(Debug, Default)]
pub(super) struct Directories {
    of: BTreeMap<ProviderId, Listing>,
    /// Those whose list is wanted and was not asked for yet.
    wanted: BTreeSet<ProviderId>,
}

impl Directories {
    /// Has the voices of `provider` listed, unless they are or can't be.
    pub(super) fn want(&mut self, provider: &ProviderId) {
        if !self.of.contains_key(provider) {
            self.wanted.insert(provider.clone());
        }
    }

    /// Something about `provider` has changed, maybe whose voices they are.
    pub(super) fn changed(&mut self, provider: &ProviderId) {
        self.of.remove(provider);
    }

    /// What is known of `voice`, if it was listed.
    pub(super) fn find(&self, voice: &ProviderVoice) -> Option<&ReadyMadeVoice> {
        match self.of.get(&voice.provider)? {
            Listing::Listed(voices) => voices.iter().find(|listed| listed.voice == *voice),
            _ => None,
        }
    }

    pub(super) fn sync(&mut self, ask: &mut dyn FnMut(Command) -> Ticket) {
        for provider in std::mem::take(&mut self.wanted) {
            let ticket = ask(Command::ListProviderVoices {
                provider: provider.clone(),
            });
            self.of.insert(provider, Listing::Asked(ticket));
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(super) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let mut listings = self.of.values_mut();
        let Some(asked) = listings.find(|l| matches!(l, Listing::Asked(own) if *own == ticket))
        else {
            return false;
        };
        *asked = match result {
            Ok(Reply::ProviderVoices { voices, .. }) => Listing::Listed(voices.clone()),
            Ok(_) => Listing::Refused("what came back is no list of voices".to_owned()),
            Err(Error::ProviderKeyMissing { .. }) => Listing::NoKey,
            Err(Error::VoicesUnavailable { reason, .. }) => {
                Listing::Refused(excerpt(reason, BRIEF))
            }
            Err(error) => Listing::Refused(excerpt(&error.to_string(), BRIEF)),
        };
        true
    }
}

/// The list while it is open for a Voice.
#[derive(Debug, Default)]
pub(super) struct Picker {
    of: Option<VoiceId>,
    search: String,
}

/// What the user wants of the list.
#[derive(Debug, Default)]
pub(super) struct Picked {
    pub(super) bind: Option<ProviderVoice>,
    /// To set a Provider Key.
    pub(super) settings: bool,
}

impl Picker {
    pub(super) fn is_open(&self, voice: VoiceId) -> bool {
        self.of == Some(voice)
    }

    /// Opens the list for `voice`, or closes it.
    pub(super) fn toggle(&mut self, voice: VoiceId) {
        let open = !self.is_open(voice);
        *self = Picker {
            of: open.then_some(voice),
            search: String::new(),
        };
    }

    /// Draws the list of what `providers` offer to `voice`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        voice: &Voice,
        providers: &[ProviderId],
        directories: &mut Directories,
        sample: &mut Sample,
    ) -> Picked {
        let mut picked = Picked::default();
        let search = TextEdit::singleline(&mut self.search)
            .hint_text("Search by name or description")
            .desired_width(f32::INFINITY);
        let search = ui.add(search);
        search.widget_info(|| {
            let mut info = egui::WidgetInfo::text_edit(true, "", &self.search, "");
            info.label = Some("Search the ready-made voices".to_owned());
            info
        });
        for provider in providers {
            directories.want(provider);
            ui.push_id(provider, |ui| {
                self.of_provider(ui, voice, provider, directories, sample, &mut picked);
            });
        }
        picked
    }

    fn of_provider(
        &self,
        ui: &mut Ui,
        voice: &Voice,
        provider: &ProviderId,
        directories: &mut Directories,
        sample: &mut Sample,
        picked: &mut Picked,
    ) {
        let name = &provider.0;
        let voices = match directories.of.get(provider) {
            None | Some(Listing::Asked(_)) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Asking {name} for its voices."));
                });
                return;
            }
            Some(Listing::NoKey) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "The voices of {name} can't be listed without a Provider Key for it."
                    ));
                    picked.settings |= ui.button("Set it in the settings…").clicked();
                });
                return;
            }
            Some(Listing::Refused(why)) => {
                let why = format!("{name} didn't list its voices: {}", sentence(why));
                ui.colored_label(legible::warning(ui.visuals()), why);
                if action(ui, "Ask again", &format!("Ask {name} again")).clicked() {
                    directories.changed(provider);
                }
                return;
            }
            Some(Listing::Listed(voices)) => voices,
        };
        let found: Vec<_> = voices.iter().filter(|v| matches(v, &self.search)).collect();
        ui.weak(match (found.len(), voices.len()) {
            (_, 0) => format!("{name} has no ready-made voices for this Provider Key."),
            (0, 1) => format!("The one voice of {name} isn't like that."),
            (0, all) => format!("None of the {all} voices of {name} is like that."),
            (1, 1) => format!("1 voice of {name}"),
            (found, all) if found == all => format!("{all} voices of {name}"),
            (found, all) => format!("{found} of {all} voices of {name}"),
        });
        let height = rows::height(ui, 2);
        let room = (height + ui.spacing().item_spacing.y) * IN_SIGHT;
        egui::ScrollArea::vertical()
            .id_salt("voices")
            .max_height(room)
            .auto_shrink([false, true])
            .show_rows(ui, height, found.len(), |ui, seen| {
                for ready_made in &found[seen] {
                    if offered(ui, voice, ready_made, sample) {
                        picked.bind = Some(ready_made.voice.clone());
                    }
                }
            });
    }
}

/// Draws one voice. Returns whether the user wants `voice` to speak with it.
fn offered(ui: &mut Ui, voice: &Voice, offered: &ReadyMadeVoice, sample: &mut Sample) -> bool {
    let mut is_picked = false;
    let name = excerpt(&offered.name, BRIEF);
    let like = offered.description.as_deref();
    let like = like.map(|like| excerpt(like, BRIEF)).unwrap_or_default();
    let is_bound =
        |b: &studio_core::VoiceBinding| b.voice == offered.voice && b.made == VoiceMade::ReadyMade;
    let id = ui.scope_id().with(&offered.voice);
    row(ui, id, 2, false, None::<()>, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if voice.bindings.iter().any(is_bound) {
                ui.label("In use");
            } else {
                let label = format!("Have “{}” speak with the voice {name}", voice.name);
                is_picked = action(ui, "Use", &label).clicked();
            }
            if offered.has_sample {
                hear(ui, &offered.voice, &name, sample);
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(Label::new(&name).truncate());
                let like = match sample.failure(&offered.voice) {
                    Some(why) => format!("Can't be heard: {why}"),
                    None => like,
                };
                ui.add(Label::new(RichText::new(like).small()).truncate());
            });
        });
    });
    is_picked
}

/// The button that plays the sample of `voice`, or stops it.
pub(super) fn hear(ui: &mut Ui, voice: &ProviderVoice, name: &str, sample: &mut Sample) {
    let (text, label) = match sample.hearing(voice) {
        Hearing::No => ("Hear", format!("Hear the voice {name}")),
        Hearing::Loading => ("Loading…", format!("Don't play the voice {name}")),
        Hearing::Playing => ("Stop", format!("Stop the voice {name}")),
    };
    if action(ui, text, &label).clicked() {
        sample.toggle(voice);
    }
}

/// Whether every word of `search` is in what is said of `voice`.
fn matches(voice: &ReadyMadeVoice, search: &str) -> bool {
    let like = voice.description.as_deref().unwrap_or_default();
    let said = format!("{} {like}", voice.name).to_lowercase();
    let search = search.to_lowercase();
    search.split_whitespace().all(|word| said.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_is_found_by_any_of_its_words() {
        let voice = ReadyMadeVoice {
            voice: ProviderVoice {
                provider: ProviderId("test".to_owned()),
                set: None,
                voice_id: "1".to_owned(),
            },
            name: "Sarah".to_owned(),
            description: Some("Warm, American, middle aged".to_owned()),
            has_sample: true,
        };
        for found in ["", "  ", "sarah", "AMERICAN war", "aged sar"] {
            assert!(matches(&voice, found), "{found:?}");
        }
        for other in ["bram", "warm british"] {
            assert!(!matches(&voice, other), "{other:?}");
        }
    }
}
