//! The Voices of the project, below its cast: what each is like, the recordings
//! it goes by, and who speaks in it.

mod edit;
mod range;

use egui::{Align, Label, Layout, RichText, Role, Ui, WidgetInfo};
use studio_core::{
    Asset, AssetId, Character, MediaKind, MediaSpec, Project, Voice, VoiceChoice, VoiceId,
    VoiceReference,
};

use crate::assets;
use crate::drafts::{Drafts, Entry};
use crate::naming::Renaming;
use crate::rows::{action, row};
use crate::words::{full_name, sentence};

use super::adding::Adding;
use super::uses::{self, Somebody};
use super::{Outcome, ask};

pub(crate) use self::edit::VoiceEdit;

/// A reference, by its place among those of its Voice.
type Place = (VoiceId, usize);

/// The section's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(super) struct Voices {
    new: Adding,
    renaming: Renaming<VoiceId>,
    /// The reference of which a part can be chosen.
    selected: Option<Place>,
    drafts: Drafts,
    /// The Voice that the user is asked about before it is deleted.
    deleting: Option<VoiceId>,
}

impl Voices {
    /// In the middle of adding one with `name`, and of asking whether `voice`, whose
    /// first recording is selected, is to be deleted.
    #[cfg(test)]
    pub(super) fn asking(name: &str, voice: Option<VoiceId>) -> Voices {
        Voices {
            new: Adding::of(name),
            selected: voice.map(|voice| (voice, 0)),
            deleting: voice,
            ..Voices::default()
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, project: &Project, out: &mut Outcome) {
        ui.heading("Voices");
        let check = |name: &str| project.voice_name(None, name);
        if let Some(name) = self.new.show(ui, "Voice", check) {
            change(out, VoiceEdit::Create { name });
        }
        if project.voices.is_empty() {
            ui.weak(
                "No Voices yet. A Voice is how somebody sounds: by recordings of them, or as a \
                 ready-made voice of a Provider. Give it to a Character, or choose it where a \
                 line is spoken.",
            );
        }
        for voice in &project.voices {
            let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.push_id(voice.id, |ui| self.voice(ui, project, voice, out));
            });
            if let Some(asset) = assets::drop_target(ui, frame.response.rect) {
                add(project, voice, asset, out);
            }
            ui.add_space(4.0);
        }
        self.drafts.settle(ui);
    }

    fn voice(&mut self, ui: &mut Ui, project: &Project, voice: &Voice, out: &mut Outcome) {
        self.header(ui, project, voice, out);
        let id = ui.make_persistent_id("description");
        let label = format!("What “{}” is like", voice.name);
        let now = voice.description.as_deref().unwrap_or_default();
        ui.weak("What it is like, for you to know it by:");
        if let Some(typed) = (self.drafts).text_box(ui, id, &label, now, Entry::Prose) {
            let description = (!typed.trim().is_empty()).then_some(typed);
            change(
                out,
                VoiceEdit::Describe {
                    voice: voice.id,
                    description,
                },
            );
        }
        self.references(ui, project, voice, out);
        let names: Vec<_> = speaking_in(project, voice.id).map(|c| &*c.name).collect();
        match names[..] {
            [] => ui.weak("No Character speaks in it yet."),
            _ => ui.label(format!("The Voice of {}", names.join(", "))),
        };
        let to = uses::show(
            ui,
            project,
            Somebody::Speaker(VoiceChoice::Voice(voice.id)),
            &voice.name,
        );
        out.select = to.or(out.select);
    }

    fn header(&mut self, ui: &mut Ui, project: &Project, voice: &Voice, out: &mut Outcome) {
        let id = voice.id;
        // A click on Rename is over before its text box takes focus.
        let renaming = self.renaming.is_of(&id);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let title = format!("“{}”", voice.name);
                if action(ui, "Delete", &format!("Delete Voice {title}")).clicked() {
                    match lost_with(project, voice) {
                        Some(_) => self.deleting = Some(id),
                        None => change(out, VoiceEdit::Delete(id)),
                    }
                }
                if action(ui, "Rename", &format!("Rename Voice {title}")).clicked() {
                    self.renaming.start(id, &voice.name);
                }
                add_menu(ui, project, voice, out);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if !renaming {
                        ui.add(Label::new(RichText::new(&voice.name).strong()).truncate());
                    }
                });
            });
        });
        if self.deleting == Some(id) {
            // Nobody may need it any more by now.
            let lost = lost_with(project, voice).unwrap_or_default();
            let question = format!("Delete {}? {lost}", voice.name);
            if let Some(delete) = ask::before_deleting(ui, question.trim_end(), &voice.name) {
                self.deleting = None;
                if delete {
                    change(out, VoiceEdit::Delete(id));
                }
            }
        }
        if !renaming {
            return;
        }
        let check = |name: &str| match project.voice_name(Some(id), name) {
            Ok(_) => Ok(()),
            Err(problem) => Err(problem.to_string()),
        };
        if let Some(name) = self.renaming.name_box(ui, &id, &voice.name, check) {
            change(out, VoiceEdit::Rename { voice: id, name });
        }
    }

    /// The recordings that `voice` goes by, in order, and what can be done to the
    /// selected one.
    fn references(&mut self, ui: &mut Ui, project: &Project, voice: &Voice, out: &mut Outcome) {
        if voice.references.is_empty() {
            ui.weak("No recordings yet. Drag some here from the Assets panel.");
            return;
        }
        // One that moves is drawn where it still is.
        let chosen = self.selected;
        for (index, reference) in voice.references.iter().enumerate() {
            let asset = project.assets.iter().find(|a| a.id == reference.asset);
            let selected = chosen == Some((voice.id, index));
            self.reference(ui, voice, (index, selected), asset, out);
            if selected && let Some(asset) = asset {
                self.selected(ui, voice, index, asset, out);
            }
        }
    }

    fn reference(
        &mut self,
        ui: &mut Ui,
        voice: &Voice,
        (index, selected): (usize, bool),
        asset: Option<&Asset>,
        out: &mut Outcome,
    ) {
        let place = (voice.id, index);
        let name = asset.map_or("A recording that is gone", |asset| &asset.name);
        let length = asset.and_then(length).unwrap_or_default();
        let part = range::in_words(voice.references[index].range, length);
        let id = ui.scope_id().with(("recording", place));
        let drawn = row(ui, id, 2, selected, None::<()>, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = format!("Remove recording {} of “{}”", index + 1, voice.name);
                if action(ui, "Remove", &label).clicked() {
                    self.selected = None;
                    out.edit = changed(VoiceEdit::references(voice, |references| {
                        references.remove(index);
                    }));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(Label::new(name).truncate());
                    ui.add(Label::new(RichText::new(&part).small().weak()).truncate());
                });
            });
        });
        let label = format!("Recording {} of “{}”, {name}", index + 1, voice.name);
        (drawn.response).widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &label));
        if drawn.response.clicked() {
            self.selected = (!selected).then_some(place);
        }
    }

    /// Where the selected recording stands, and which part of it is gone by.
    fn selected(
        &mut self,
        ui: &mut Ui,
        voice: &Voice,
        index: usize,
        asset: &Asset,
        out: &mut Outcome,
    ) {
        let last = voice.references.len() - 1;
        ui.horizontal_wrapped(|ui| {
            for (text, to) in [
                ("Move up", index.checked_sub(1)),
                ("Move down", (index < last).then_some(index + 1)),
            ] {
                let button = ui.add_enabled(to.is_some(), egui::Button::new(text));
                if let Some(to) = to.filter(|_| button.clicked()) {
                    self.selected = Some((voice.id, to));
                    out.edit = changed(VoiceEdit::references(voice, |r| r.swap(index, to)));
                }
            }
        });
        if last > 0 {
            ui.weak("An Endpoint that has no room for all of them gets the first ones.");
        }
        let Some(length) = length(asset) else {
            return;
        };
        let range = voice.references[index].range;
        let mut part = None;
        match range::boxes(ui, &mut self.drafts, range, length) {
            Some(Ok(range)) => part = Some(range),
            Some(Err(why)) => out.refused = Some(why),
            None => {}
        }
        let all = egui::Button::new("Use all of it");
        if ui.add_enabled(range.is_some(), all).clicked() {
            part = Some(None);
        }
        if let Some(part) = part {
            out.edit = changed(VoiceEdit::ranged(voice, index, part)).or(out.edit.take());
        }
    }
}

/// The menu of the Voices that `character` may speak in.
pub(super) fn menu(ui: &mut Ui, project: &Project, character: &Character, out: &mut Outcome) {
    let name = |id| {
        let voice = project.voices.iter().find(|voice| voice.id == id);
        voice.map_or("None", |voice| &voice.name)
    };
    ui.horizontal(|ui| {
        ui.label("Voice");
        if project.voices.is_empty() {
            ui.weak("The project has none yet. Add one below.");
            return;
        }
        let shown = character.voice.map_or("None", name);
        let menu = egui::ComboBox::from_id_salt(("voice of", character.id))
            .selected_text(shown)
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

fn change(out: &mut Outcome, edit: VoiceEdit) {
    out.edit = Some(super::Edit::Voice(edit));
}

fn changed(edit: Option<VoiceEdit>) -> Option<super::Edit> {
    edit.map(super::Edit::Voice)
}

fn speaking_in(project: &Project, voice: VoiceId) -> impl Iterator<Item = &Character> {
    let characters = project.characters.iter();
    characters.filter(move |character| character.voice == Some(voice))
}

/// What is lost with `voice`, if anything is.
fn lost_with(project: &Project, voice: &Voice) -> Option<String> {
    let characters = || speaking_in(project, voice.id);
    let speakers = characters().map(|character| VoiceChoice::Character(character.id));
    let speakers = speakers.chain([VoiceChoice::Voice(voice.id)]);
    let mut users: Vec<String> = Vec::new();
    for (owned, _) in speakers.flat_map(|s| uses::of(project, Somebody::Speaker(s))) {
        let name = full_name(project, owned.owner);
        users.extend(name.filter(|name| !users.contains(name)));
    }
    let names: Vec<_> = characters().map(|character| &*character.name).collect();
    let mut lost = Vec::new();
    if !names.is_empty() {
        lost.push(format!("{} will have no Voice.", names.join(", ")));
    }
    if !users.is_empty() {
        let users = sentence(&users.join(", "));
        let users = users.trim_end_matches('.');
        lost.push(format!(
            "{users} won't run until somebody else speaks there."
        ));
    }
    (!lost.is_empty()).then(|| lost.join(" "))
}

/// How many seconds `asset` has, if it is audio.
fn length(asset: &Asset) -> Option<studio_core::Rational> {
    match &asset.spec {
        MediaSpec::Audio(audio) => Some(audio.duration),
        _ => None,
    }
}

/// Every recording of the project, to be added without dragging it.
fn add_menu(ui: &mut Ui, project: &Project, voice: &Voice, out: &mut Outcome) {
    let sounds = || {
        let assets = project.assets.iter();
        assets.filter(|asset| asset.kind() == MediaKind::Audio)
    };
    let menu = ui.menu_button(RichText::new("Add").small(), |ui| {
        if sounds().next().is_none() {
            ui.weak("The project has no audio yet");
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for asset in sounds() {
                if ui.button(&asset.name).clicked() {
                    add(project, voice, asset.id, out);
                }
            }
        });
    });
    let label = format!("Add a recording to “{}”", voice.name);
    (menu.response).widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
}

/// Adds an Asset after the references of `voice`, if it is audio.
fn add(project: &Project, voice: &Voice, asset: AssetId, out: &mut Outcome) {
    let Some(asset) = project.assets.iter().find(|a| a.id == asset) else {
        return;
    };
    let kind = match asset.kind() {
        MediaKind::Audio => {
            out.edit = changed(VoiceEdit::references(voice, |references| {
                references.push(VoiceReference {
                    asset: asset.id,
                    range: None,
                });
            }));
            return;
        }
        MediaKind::Video => "a video",
        MediaKind::Image => "an image",
    };
    out.refused = Some(format!(
        "{} is {kind}. Only an audio file can say what {} sounds like.",
        asset.name, voice.name
    ));
}
