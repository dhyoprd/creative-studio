//! The Voices of the project, below its cast: what each is like, the recordings
//! it goes by, what it speaks with at the Providers, and who speaks in it.

mod at_providers;
mod bound;
mod cloning;
mod edit;
mod range;
mod ready_made;
mod sample;

use egui::{Align, Label, Layout, RichText, Role, Ui, UiBuilder, WidgetInfo};
use studio_core::{
    Asset, Capability, Character, EndpointDescriptor, MediaKind, MediaSpec, Project, ProviderId,
    ProviderVoice, Rational, Voice, VoiceChoice, VoiceClone, VoiceId, VoiceReference,
};

use crate::assets;
use crate::drafts::{Drafts, Entry};
use crate::inspector::Endpoints;
use crate::jobs;
use crate::naming::Renaming;
use crate::rows::{action, row};
use crate::words::full_name;

use super::adding::Adding;
use super::uses::{self, Somebody};
use super::{Outcome, Target, card};

pub(crate) use self::at_providers::AtProviders;
pub(crate) use self::cloning::{Going, sent};
use self::edit::Change;
pub(crate) use self::edit::VoiceEdit;
use self::ready_made::Picker;

/// What the user wants of a Provider, which changes nothing that Undo brings
/// back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    Clone {
        voice: VoiceId,
        provider: ProviderId,
    },
    /// Deletes a clone from the user's account.
    RemoveClone(ProviderVoice),
    Cancel(jobs::Ask),
}

/// What the section shows beside the project.
pub(crate) struct Shown<'a> {
    pub(crate) endpoints: &'a Endpoints,
    /// The clones that are being made.
    pub(crate) going: Vec<Going>,
    /// The Voices whose cloning was asked for, which the engine has yet to
    /// answer.
    pub(crate) asked: Vec<VoiceId>,
}

impl Shown<'_> {
    fn of(&self, capability: Capability) -> impl Iterator<Item = &EndpointDescriptor> {
        self.endpoints.get(&capability).into_iter().flatten()
    }

    /// The Endpoints that clone Voices.
    fn cloners(&self) -> impl Iterator<Item = &EndpointDescriptor> {
        self.of(Capability::VoiceClone)
    }

    /// The Providers that speak in voices of their own.
    fn with_voices(&self) -> Vec<ProviderId> {
        let speakers = self.of(Capability::TextToSpeech);
        let own = speakers.filter(|endpoint| endpoint.limits.speech.own_voices.is_some());
        let mut providers: Vec<_> = own.map(|endpoint| endpoint.provider.clone()).collect();
        providers.sort();
        providers.dedup();
        providers
    }
}

/// A recording of a Voice, which stays the same one when others come and go.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Selected {
    voice: VoiceId,
    index: usize,
    reference: VoiceReference,
}

/// The section's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(super) struct Voices {
    new: Adding,
    renaming: Renaming<VoiceId>,
    /// The recording of which a part can be chosen.
    selected: Option<Selected>,
    drafts: Drafts,
    /// The Voice that the user is asked about before it is deleted.
    deleting: Option<VoiceId>,
    picker: Picker,
    pub(super) at_providers: AtProviders,
}

impl Voices {
    /// In the middle of adding one with `name`, and of asking whether `voice`, whose
    /// first recording is selected, is to be deleted. The list of ready-made voices
    /// is open for `voice`, too.
    #[cfg(test)]
    pub(super) fn asking(name: &str, voice: Option<&Voice>) -> Voices {
        let mut picker = Picker::default();
        if let Some(voice) = voice {
            picker.toggle(voice.id);
        }
        Voices {
            picker,
            new: Adding::of(name),
            selected: voice.map(|voice| Selected {
                voice: voice.id,
                index: 0,
                reference: voice.references[0],
            }),
            deleting: voice.map(|voice| voice.id),
            ..Voices::default()
        }
    }

    /// Draws the section, scrolled to `target` if that is in it.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        shown: &Shown<'_>,
        target: Option<Target>,
        out: &mut Outcome,
    ) {
        let heading = ui.heading("Voices");
        if target == Some(Target::Voices) {
            heading.scroll_to_me(Some(Align::Min));
        }
        let check = |name: &str| project.voice_name(None, name);
        if let Some(name) = self.new.show(ui, "Voice", check) {
            out.voices.push(VoiceEdit::Create { name });
        }
        if project.voices.is_empty() {
            ui.weak(
                "No Voices yet. A Voice is how somebody sounds: by recordings of them, or as a \
                 ready-made voice of a Provider. Give it to a Character, or choose it where a \
                 line is spoken.",
            );
        }
        for voice in &project.voices {
            let mut changes = Vec::new();
            let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.push_id(voice.id, |ui| {
                    self.voice(ui, project, voice, shown, &mut changes, out);
                });
            });
            if target == Some(Target::Voice(voice.id)) {
                frame.response.scroll_to_me(Some(Align::Min));
            }
            let dropped = assets::drop_target(ui, frame.response.rect);
            if let Some(asset) = dropped.and_then(|id| project.assets.iter().find(|a| a.id == id)) {
                match kind_of_no_recording(asset) {
                    None => changes.push(Change::Add(asset.id)),
                    Some(kind) => {
                        out.refused = Some(format!(
                            "{} is {kind}. Only a recording can say what {} sounds like.",
                            asset.name, voice.name
                        ));
                    }
                }
            }
            out.voices.extend(edit::of_references(voice, changes));
            ui.add_space(4.0);
        }
        bound::left(ui, project, out);
        self.drafts.settle(ui);
    }

    fn voice(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        voice: &Voice,
        shown: &Shown<'_>,
        changes: &mut Vec<Change>,
        out: &mut Outcome,
    ) {
        let clicked = self.header(ui, project, voice, changes, out);
        let id = ui.make_persistent_id("description");
        let label = format!("What “{}” is like", voice.name);
        let now = voice.description.as_deref().unwrap_or_default();
        ui.weak("What it is like, for you to know it by:");
        if let Some(typed) = (self.drafts).text_box(ui, id, &label, now, Entry::Prose) {
            let description = (!typed.trim().is_empty()).then_some(typed);
            if description != voice.description {
                out.voices.push(VoiceEdit::Describe {
                    voice: voice.id,
                    description,
                });
            }
        }
        // After what was typed before the click.
        out.voices.extend(clicked);
        self.references(ui, project, voice, changes, out);
        self.at_providers(ui, project, voice, shown, out);
        let names = names_of(project, voice.id);
        match names.is_empty() {
            true => ui.weak("No Character speaks in it yet."),
            false => ui.label(format!("The Voice of {names}")),
        };
        let to = uses::show(ui, project, &spoken_as(project, voice.id), &voice.name);
        out.select = to.or(out.select);
    }

    /// What `voice` speaks with at the Providers, and how it gets more of that.
    fn at_providers(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        voice: &Voice,
        shown: &Shown<'_>,
        out: &mut Outcome,
    ) {
        let at = &mut self.at_providers;
        // While it is being cloned, or asked for, another clone is no use.
        let is_going = shown.going.iter().any(|going| going.voice == voice.id);
        let is_busy = is_going || shown.asked.contains(&voice.id);
        let can_clone = |clone: &ProviderVoice| {
            let mut cloners = shown.cloners();
            !is_busy && cloners.any(|endpoint| endpoint.provider == clone.provider)
        };
        bound::show(ui, project, voice, at, &can_clone, out);
        cloning::show(ui, project, voice, at, shown, out);
        let providers = shown.with_voices();
        if providers.is_empty() {
            return;
        }
        let is_open = self.picker.is_open(voice.id);
        let (text, label) = match is_open {
            false => (
                "Choose a ready-made voice…",
                format!("Choose a ready-made voice for “{}”…", voice.name),
            ),
            true => (
                "Close the list",
                format!("Close the ready-made voices for “{}”", voice.name),
            ),
        };
        let button = ui.button(text);
        button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if button.clicked() {
            at.sample.stop();
            self.picker.toggle(voice.id);
        }
        if is_open {
            let (directories, sample) = (&mut at.directories, &mut at.sample);
            let picked = (self.picker).show(ui, voice, &providers, directories, sample);
            out.settings |= picked.settings;
            let bind = picked.bind.map(|to| VoiceEdit::Bind {
                voice: voice.id,
                to,
            });
            out.voices.extend(bind);
        }
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        voice: &Voice,
        changes: &mut Vec<Change>,
        out: &mut Outcome,
    ) -> Option<VoiceEdit> {
        let id = voice.id;
        // A click on Rename is over before its text box takes focus.
        let renaming = self.renaming.is_of(&id);
        let clicked = card::header(ui, ("Voice", &voice.name), renaming, |ui| {
            let label = format!("Add a recording to “{}”", voice.name);
            let none = "The project has no recordings yet";
            let recording = card::add_menu(ui, project, MediaKind::Audio, &label, none);
            changes.extend(recording.map(Change::Add));
        });
        let lost = lost_with(project, voice);
        let mut is_deleted = clicked.delete && lost.is_none();
        if clicked.delete && !is_deleted {
            self.deleting = Some(id);
        }
        if clicked.rename {
            self.renaming.start(id, &voice.name);
        }
        if self.deleting == Some(id) {
            // Nobody may need it any more by now.
            let question = format!("Delete {}? {}", voice.name, lost.unwrap_or_default());
            let said = card::before_deleting(ui, question.trim_end(), &voice.name);
            for clone in clones_of(project, voice.id) {
                bound::delete(ui, clone, out);
            }
            if said.is_some() {
                self.deleting = None;
            }
            is_deleted |= said == Some(true);
        }
        if renaming {
            let check = |name: &str| match project.voice_name(Some(id), name) {
                Ok(_) => Ok(()),
                Err(problem) => Err(problem.to_string()),
            };
            let name = self.renaming.name_box(ui, &id, &voice.name, check);
            let renamed = name.map(|name| VoiceEdit::Rename { voice: id, name });
            out.voices.extend(renamed);
        }
        is_deleted.then_some(VoiceEdit::Delete(id))
    }

    /// The recordings that `voice` goes by, in order, and what can be done to the
    /// selected one.
    fn references(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        voice: &Voice,
        changes: &mut Vec<Change>,
        out: &mut Outcome,
    ) {
        self.follow(voice);
        if voice.references.is_empty() {
            ui.weak("No recordings yet. Drag some here from the Assets panel.");
            return;
        }
        let selected = self.selected.filter(|selected| selected.voice == voice.id);
        for (index, reference) in voice.references.iter().enumerate() {
            let asset = project.assets.iter().find(|a| a.id == reference.asset);
            let is_selected = selected.is_some_and(|selected| selected.index == index);
            self.reference(ui, voice, index, asset, is_selected, changes);
            if let Some(asset) = asset.filter(|_| is_selected) {
                // So that its buttons keep the keyboard when the recording moves.
                let id = ui.scope_id().with("selected recording");
                ui.scope_builder(UiBuilder::new().scope_id(id), |ui| {
                    self.selected(ui, voice, index, asset, changes, out);
                });
            }
        }
    }

    /// Selects what was selected where it is now, if it is still there.
    fn follow(&mut self, voice: &Voice) {
        let Some(selected) = &mut self.selected else {
            return;
        };
        if selected.voice != voice.id {
            return;
        }
        let references = &voice.references;
        let at = references.get(selected.index);
        let is_it = |reference: &&VoiceReference| **reference == selected.reference;
        // Of the same recording another part may be gone by since.
        let is_of_it = |reference: &&VoiceReference| reference.asset == selected.reference.asset;
        let place = |is: &dyn Fn(&&VoiceReference) -> bool| references.iter().position(|r| is(&r));
        let here = at.filter(is_it).map(|_| selected.index);
        let here = here.or_else(|| place(&is_it));
        let here = here.or_else(|| at.filter(is_of_it).map(|_| selected.index));
        match here.or_else(|| place(&is_of_it)) {
            Some(index) => {
                selected.index = index;
                selected.reference = references[index];
            }
            None => self.selected = None,
        }
    }

    fn reference(
        &mut self,
        ui: &mut Ui,
        voice: &Voice,
        index: usize,
        asset: Option<&Asset>,
        is_selected: bool,
        changes: &mut Vec<Change>,
    ) {
        let reference = voice.references[index];
        let name = asset.map_or("A recording that is gone", |asset| &asset.name);
        let length = asset.and_then(length).unwrap_or_default();
        let part = range::in_words(reference.range, length);
        let id = ui.scope_id().with(("recording", index));
        let drawn = row(ui, id, 2, is_selected, None::<()>, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = format!("Remove recording {} of “{}”", index + 1, voice.name);
                if action(ui, "Remove", &label).clicked() {
                    changes.push(Change::Remove(index));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(Label::new(name).truncate());
                    ui.add(Label::new(RichText::new(&part).small().weak()).truncate());
                });
            });
        });
        let label = format!("Recording {} of “{}”, {name}", index + 1, voice.name);
        (drawn.response)
            .widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, &label));
        if drawn.response.clicked() {
            self.selected = (!is_selected).then_some(Selected {
                voice: voice.id,
                index,
                reference,
            });
        }
    }

    /// Where the selected recording stands, and which part of it is gone by.
    fn selected(
        &mut self,
        ui: &mut Ui,
        voice: &Voice,
        index: usize,
        asset: &Asset,
        changes: &mut Vec<Change>,
        out: &mut Outcome,
    ) {
        let last = voice.references.len() - 1;
        ui.horizontal_wrapped(|ui| {
            for (text, to) in [
                ("Move up", index.checked_sub(1)),
                ("Move down", (index < last).then_some(index + 1)),
            ] {
                let button = ui.add_enabled(to.is_some(), egui::Button::new(text));
                let to = to.filter(|_| button.clicked());
                changes.extend(to.map(|to| Change::Swap(index, to)));
            }
        });
        if last > 0 {
            ui.weak("An Endpoint that has no room for all of them gets the first ones.");
        }
        let Some(length) = length(asset) else {
            return;
        };
        let range = voice.references[index].range;
        match range::boxes(ui, &mut self.drafts, range, length) {
            Some(Ok(range)) => changes.push(Change::Range(index, range)),
            Some(Err(why)) => out.refused = Some(why),
            None => {}
        }
        let all = egui::Button::new("Use all of it");
        if ui.add_enabled(range.is_some(), all).clicked() {
            changes.push(Change::Range(index, None));
        }
    }
}

/// The menu of the Voices that `character` may speak in.
pub(super) fn menu(ui: &mut Ui, project: &Project, character: &Character, out: &mut Outcome) {
    let name = |id| project.voice(id).map_or("None", |voice| &voice.name);
    ui.horizontal(|ui| {
        ui.label("Voice");
        if project.voices.is_empty() {
            ui.weak("The project has none yet. Add one below.");
            return;
        }
        let menu = egui::ComboBox::from_id_salt(("voice of", character.id))
            .selected_text(character.voice.map_or("None", name))
            .show_ui(ui, |ui| {
                let voices = project.voices.iter().map(|voice| Some(voice.id));
                for voice in [None].into_iter().chain(voices) {
                    let is_it = voice == character.voice;
                    let item = ui.selectable_label(is_it, voice.map_or("None", name));
                    let label = match voice {
                        Some(voice) => {
                            format!("Have “{}” speak as {}", character.name, name(voice))
                        }
                        None => format!("Have “{}” speak in no Voice", character.name),
                    };
                    item.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
                    if item.clicked() && !is_it {
                        out.edit = Some(super::Edit::SetVoice {
                            character: character.id,
                            voice,
                        });
                    }
                }
            });
        let label = format!("Voice of “{}”", character.name);
        (menu.response).widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
    });
}

fn speaking_in(project: &Project, voice: VoiceId) -> impl Iterator<Item = &Character> {
    let characters = project.characters.iter();
    characters.filter(move |character| character.voice == Some(voice))
}

/// The names of the Characters that speak in `voice`, if any does.
fn names_of(project: &Project, voice: VoiceId) -> String {
    let names: Vec<_> = speaking_in(project, voice).map(|c| &*c.name).collect();
    names.join(", ")
}

/// Everybody that a line in `voice` may be spoken as.
fn spoken_as(project: &Project, voice: VoiceId) -> Vec<Somebody> {
    let characters = speaking_in(project, voice).map(|c| VoiceChoice::Character(c.id));
    let everybody = characters.chain([VoiceChoice::Voice(voice)]);
    everybody.map(Somebody::SpeaksAs).collect()
}

/// The clones that there are of `voice`, whether it speaks with them or not.
fn clones_of(project: &Project, voice: VoiceId) -> impl Iterator<Item = &VoiceClone> {
    let clones = project.clones.iter();
    clones.filter(move |clone| clone.cloned_from == voice)
}

/// What is lost with `voice`, or left behind, if anything is.
fn lost_with(project: &Project, voice: &Voice) -> Option<String> {
    let names = names_of(project, voice.id);
    let users: Vec<_> = uses::of(project, &spoken_as(project, voice.id))
        .filter_map(|(owned, _)| full_name(project, owned.owner))
        .collect();
    let names = (!names.is_empty()).then(|| format!("{names} will have no Voice."));
    let users = (!users.is_empty()).then(|| {
        let users = users.join(", ");
        format!("{users} won't run until somebody else speaks there.")
    });
    let clones = clones_of(project, voice.id).map(|clone| {
        format!(
            "Its clone stays in your account with {}, until you delete it there.",
            clone.voice.provider.0
        )
    });
    let lost: Vec<_> = names.into_iter().chain(users).chain(clones).collect();
    (!lost.is_empty()).then(|| lost.join(" "))
}

/// How many seconds `asset` has, if it is audio.
fn length(asset: &Asset) -> Option<Rational> {
    match &asset.spec {
        MediaSpec::Audio(audio) => Some(audio.duration),
        _ => None,
    }
}

/// What `asset` is, if a Voice can't go by it.
fn kind_of_no_recording(asset: &Asset) -> Option<&'static str> {
    match asset.kind() {
        MediaKind::Audio => None,
        MediaKind::Video => Some("a video"),
        MediaKind::Image => Some("an image"),
    }
}
