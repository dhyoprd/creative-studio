//! The Characters panel: the project's cast, each with the images that show
//! it, and the Voices that it speaks in. It draws a [`Project`] and hands back what the user asked for; it sends
//! nothing itself.

mod adding;
mod card;
mod crop;
mod edit;
mod picture;
mod suggestion;
mod uses;
mod voices;

use egui::{Align, Label, Layout, Rect, RichText, Role, Ui, WidgetInfo};
use studio_core::{
    Asset, AssetId, Character, CharacterId, CharacterReference, MediaKind, Project, VoiceId,
};

use crate::Panel;
use crate::assets;
use crate::drafts::Drafts;
use crate::errands::Errand;
use crate::jobs;
use crate::legible::{self, aside};
use crate::naming::Renaming;
use crate::reach;
use crate::rows::{action, draw_landing, landing, row};
use crate::selection::Selection;
use crate::viewport::Viewport;
use crate::words::full_name;

use self::adding::Adding;
use self::crop::{Cropped, Drawing};
pub(crate) use self::edit::Edit;
pub(crate) use self::picture::Picture;
pub(crate) use self::suggestion::Suggestions;
use self::uses::Somebody;
pub(crate) use self::voices::{AtProviders, Cloning, Shown, recordings_sent};
use self::voices::{VoiceEdit, Voices};

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// What was typed into a box that let go, and what was clicked to have it let
    /// go, in that order.
    voices: Vec<VoiceEdit>,
    edit: Option<Edit>,
    /// Why something the user tried can't be.
    pub(crate) refused: Option<String>,
    /// What the user wants a Provider to do, which Undo doesn't bring back.
    pub(crate) errand: Option<Errand>,
    /// The cloning that the user wants stopped.
    pub(crate) cancel: Option<jobs::Ask>,
    /// The user wants to set a Provider Key.
    pub(crate) settings: bool,
    /// The user wants to see to the Models.
    pub(crate) models: bool,
    /// Where the user wants to go.
    pub(crate) select: Option<Selection>,
}

impl Outcome {
    /// All that is changed, in order, which is one gesture.
    pub(crate) fn edits(&mut self) -> Vec<Edit> {
        let voices = std::mem::take(&mut self.voices);
        let voices = voices.into_iter().map(Edit::Voice);
        voices.chain(self.edit.take()).collect()
    }
}

/// What of the panel another one leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Cast,
    Character(CharacterId),
    Voices,
    Voice(VoiceId),
}

/// A reference, by its place among those of its Character.
type Place = (CharacterId, usize);

/// What a dragged row carries.
#[derive(Debug, Clone, Copy)]
struct Dragged(Place);

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct CharactersPanel {
    /// The Character about to be added.
    new: Adding,
    renaming: Renaming<CharacterId>,
    /// The reference whose picture is shown.
    selected: Option<Place>,
    drafts: Drafts,
    drawing: Drawing,
    /// The Character that the user is asked about before it is deleted.
    deleting: Option<CharacterId>,
    pub(crate) picture: Picture,
    pub(crate) suggestions: Suggestions,
    voices: Voices,
    /// What to scroll to when next drawn.
    target: Option<Target>,
}

impl CharactersPanel {
    /// Has the panel show `target` when next drawn.
    pub(crate) fn lead_to(&mut self, target: Target) {
        self.target = Some(target);
    }

    /// What the Providers have for the Voices.
    pub(crate) fn at_providers(&mut self) -> &mut AtProviders {
        &mut self.voices.at_providers
    }

    /// Draws the panel for `project`, with pictures from `viewport`.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        shown: &Shown<'_>,
        viewport: &mut Viewport,
    ) -> Outcome {
        let mut out = Outcome::default();
        ui.style_mut().interaction.selectable_labels = false;
        let check = |name: &str| project.character_name(None, name);
        if let Some(name) = self.new.show(ui, "Character", check) {
            out.edit = Some(Edit::Create { name });
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if project.characters.is_empty() {
                    ui.vertical_centered(|ui| ui.heading(Panel::Characters.empty_heading()));
                }
                for character in &project.characters {
                    let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.header(ui, project, character, &mut out);
                        voices::menu(ui, project, character, &mut out);
                        self.references(ui, project, character, viewport, &mut out);
                        let somebody = Somebody::Character(character.id);
                        let to = uses::show(ui, project, &[somebody], &character.name);
                        out.select = to.or(out.select);
                        if !character.references.is_empty() {
                            self.suggestion(ui, project, character, &mut out);
                        }
                    });
                    if self.target == Some(Target::Character(character.id)) {
                        frame.response.scroll_to_me(Some(Align::Min));
                    }
                    if let Some(asset) = assets::drop_target(ui, frame.response.rect) {
                        add(project, character, asset, &mut out);
                    }
                    ui.add_space(4.0);
                }
                ui.separator();
                (self.voices).show(ui, project, shown, self.target, &mut out);
                reach::follow(ui);
            });
        self.target = None;
        self.drafts.settle(ui);
        // A reference that changed its place is still the one to look at.
        if let Some(Edit::SetReferences {
            character,
            references,
        }) = &out.edit
        {
            self.follow(project, *character, references);
        }
        out
    }

    fn header(&mut self, ui: &mut Ui, project: &Project, character: &Character, out: &mut Outcome) {
        let id = character.id;
        // A click on Rename is over before its text box takes focus.
        let renaming = self.renaming.is_of(&id);
        let named = ("Character", &*character.name);
        let clicked = card::header(ui, named, renaming, |ui| {
            let label = format!("Add an image to “{}”", character.name);
            let none = "The project has no images yet";
            let image = card::add_menu(ui, project, MediaKind::Image, &label, none);
            if let Some(image) = image {
                add(project, character, image, out);
            }
        });
        if clicked.delete {
            match uses::of(project, &[Somebody::Character(id)]).next() {
                Some(_) => self.deleting = Some(id),
                None => out.edit = Some(Edit::Delete(id)),
            }
        }
        if clicked.rename {
            self.renaming.start(id, &character.name);
        }
        if self.deleting == Some(id) {
            self.ask_to_delete(ui, project, character, out);
        }
        if !renaming {
            return;
        }
        let check = |name: &str| match project.character_name(Some(id), name) {
            Ok(_) => Ok(()),
            Err(problem) => Err(problem.to_string()),
        };
        if let Some(name) = (self.renaming).name_box(ui, &id, &character.name, check) {
            out.edit = Some(Edit::Rename {
                character: id,
                name,
            });
        }
    }

    /// Says which Shots and Cues lose `character`, and deletes it if that is all right.
    fn ask_to_delete(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        character: &Character,
        out: &mut Outcome,
    ) {
        let users: Vec<_> = uses::of(project, &[Somebody::Character(character.id)])
            .filter_map(|(owned, _)| full_name(project, owned.owner))
            .collect();
        let question = format!(
            "Delete {}? Used in {}, which then won't run until it is taken out there.",
            character.name,
            users.join(", ")
        );
        if let Some(delete) = card::before_deleting(ui, &question, &character.name) {
            self.deleting = None;
            if delete {
                out.edit = Some(Edit::Delete(character.id));
            }
        }
    }

    /// The references of `character` in order, and the selected one in full.
    fn references(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        character: &Character,
        viewport: &mut Viewport,
        out: &mut Outcome,
    ) {
        if character.references.is_empty() {
            ui.weak("No images yet. Drag some here from the Assets panel.");
            return;
        }
        let top = ui.cursor().min;
        let mut rows = Vec::new();
        for (index, reference) in character.references.iter().enumerate() {
            let place = (character.id, index);
            let selected = self.selected == Some(place);
            let asset = project.assets.iter().find(|a| a.id == reference.asset);
            rows.push(self.reference(ui, character, index, asset, out));
            if selected && let Some(asset) = asset {
                self.selected(ui, character, index, asset, viewport, out);
            }
        }
        let area = Rect::from_min_max(top, ui.cursor().min.max(ui.max_rect().right_top()));
        if let Some((from, to)) = dropped(ui, character.id, &rows, area) {
            out.edit = Edit::moved(character, from, to).or(out.edit.take());
        }
    }

    /// What the engine suggests of the references.
    fn suggestion(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        character: &Character,
        out: &mut Outcome,
    ) {
        let said = self.suggestions.show(ui, character, &project.assets);
        out.models |= said.models;
        if let Some(references) = said.accepted {
            out.edit = Edit::references(character, |now| *now = references).or(out.edit.take());
        }
    }

    /// The row of one reference. Returns where it is.
    fn reference(
        &mut self,
        ui: &mut Ui,
        character: &Character,
        index: usize,
        asset: Option<&Asset>,
        out: &mut Outcome,
    ) -> Rect {
        let place = (character.id, index);
        let selected = self.selected == Some(place);
        let name = asset.map_or("An image that is gone", |asset| &asset.name);
        let view = match index {
            0 => "Main view".to_owned(),
            _ => format!("View {}", index + 1),
        };
        let crop = character.references[index].crop;
        let what = match crop {
            Some(crop) => format!("{view}, {}×{} of it", crop.width, crop.height),
            None => view,
        };
        let id = ui.scope_id().with(("reference", place));
        let note = self.suggestions.note(character, index);
        let note = note.map(suggestion::in_words);
        let lines = if note.is_some() { 3 } else { 2 };
        let drawn = row(ui, id, lines, selected, Some(Dragged(place)), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = format!("Remove image {} of “{}”", index + 1, character.name);
                if action(ui, "Remove", &label).clicked() {
                    out.edit = Edit::references(character, |references| {
                        references.remove(index);
                    });
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(Label::new(name).truncate());
                    ui.add(Label::new(RichText::new(&what).small().weak()).truncate());
                    if let Some(note) = &note {
                        ui.add(Label::new(RichText::new(note).small()).truncate());
                    }
                });
            });
        });
        let label = format!("Image {} of “{}”, {name}", index + 1, character.name);
        (drawn.response).widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &label));
        if drawn.response.clicked() {
            self.selected = (!selected).then_some(place);
        }
        drawn.rect
    }

    /// The picture of a reference, and what can be done to it.
    fn selected(
        &mut self,
        ui: &mut Ui,
        character: &Character,
        index: usize,
        asset: &Asset,
        viewport: &mut Viewport,
        out: &mut Outcome,
    ) {
        let last = character.references.len() - 1;
        ui.horizontal_wrapped(|ui| {
            let mut move_to = |ui: &mut Ui, text: &str, to: Option<usize>| {
                if ui
                    .add_enabled(to.is_some(), egui::Button::new(text))
                    .clicked()
                    && let Some(to) = to
                {
                    out.edit = Edit::moved(character, index, to);
                }
            };
            move_to(ui, "Make main view", (index > 0).then_some(0));
            move_to(ui, "Move up", index.checked_sub(1));
            move_to(ui, "Move down", (index < last).then_some(index + 1));
        });
        let Some(size) = asset.spec.size() else {
            return;
        };
        let image = Cropped {
            size,
            crop: character.references[index].crop,
            suggested: self.suggestions.crop(character, index),
        };
        self.picture.want(asset.id);
        let mut cropped = None;
        match self.picture.failure(asset.id) {
            Some(why) => {
                let why = format!("The picture can't be shown: {why}.");
                ui.colored_label(legible::error(ui.visuals()), why);
            }
            None => {
                let stream = self.picture.stream(asset.id);
                let frame = stream.and_then(|stream| viewport.latest(stream));
                cropped = crop::picture(ui, &mut self.drawing, frame, image);
            }
        }
        match crop::boxes(ui, &mut self.drafts, image) {
            Some(Ok(crop)) => cropped = Some(crop),
            Some(Err(why)) => out.refused = Some(why),
            None => {}
        }
        ui.horizontal(|ui| {
            let whole = egui::Button::new("Use the whole image");
            if ui.add_enabled(image.crop.is_some(), whole).clicked() {
                cropped = Some(None);
            }
        });
        aside(ui, "Drag on the picture to crop it.");
        if image.suggested.is_some() {
            aside(ui, "The dashed line is the crop suggested below.");
        }
        if let Some(crop) = cropped {
            out.edit = Edit::cropped(character, index, crop).or(out.edit.take());
        }
    }

    /// Selects what was selected in the place it has among `references`.
    fn follow(
        &mut self,
        project: &Project,
        character: CharacterId,
        references: &[CharacterReference],
    ) {
        let Some((of, index)) = self.selected.filter(|(of, _)| *of == character) else {
            return;
        };
        let before = project.characters.iter().find(|c| c.id == of);
        let before = before.map_or(&[][..], |c| &c.references);
        let was = before.get(index);
        // Cropped where it was, or one was added: it is where it was.
        let is_there = before.len() <= references.len()
            && (references.get(index) == was
                || (before.iter().zip(references)).all(|(a, b)| a.asset == b.asset));
        if !is_there {
            let now = references.iter().position(|r| Some(r) == was);
            self.selected = now.map(|now| (of, now));
        }
    }
}

/// Adds an Asset after the references of `character`, if it is an image.
fn add(project: &Project, character: &Character, asset: AssetId, out: &mut Outcome) {
    let Some(asset) = project.assets.iter().find(|a| a.id == asset) else {
        return;
    };
    let kind = match asset.kind() {
        MediaKind::Image => {
            out.edit = Edit::references(character, |references| {
                references.push(CharacterReference {
                    asset: asset.id,
                    crop: None,
                });
            });
            return;
        }
        MediaKind::Video => "a video",
        MediaKind::Audio => "sound",
        MediaKind::Mesh => "a mesh",
        MediaKind::Splat => "a splat",
    };
    out.refused = Some(format!(
        "{} is {kind}. Only an image can show what {} looks like.",
        asset.name, character.name
    ));
}

/// Shows where the reference of `character` that is being dragged over `area`
/// would land among `rows`. Once let go, returns where it was and will be.
fn dropped(ui: &Ui, character: CharacterId, rows: &[Rect], area: Rect) -> Option<(usize, usize)> {
    let ctx = ui.ctx();
    let Dragged((of, from)) = *egui::DragAndDrop::payload::<Dragged>(ctx)?;
    let (at, released) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.any_released()));
    let at = at.filter(|at| of == character && area.contains(*at))?;
    let rows: Vec<_> = rows.iter().copied().enumerate().collect();
    let (to, line) = landing(&rows, &from, at.y, area);
    if released {
        egui::DragAndDrop::clear_payload(ctx);
        return Some((from, to));
    }
    draw_landing(ui, line);
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use studio_core::api::{Command, Event, Reply};
    use studio_core::{
        AccountHash, AudioSpec, BlobHash, Capability, CloneGap, CloneStanding, CloningOutcome,
        Crop, EndpointDescriptor, ImageSpec, JobRecordId, Limits, MediaSpec, ProjectId, ProviderId,
        ProviderVoice, Rational, ReadyMadeVoice, SpeechLimits, TimeRange, Voice, VoiceBinding,
        VoiceClone, VoiceMade, VoiceReference, VoiceSet,
    };
    use studio_render::TextureRegistry;

    use super::*;
    use crate::client::Ticket;
    use crate::inspector::Endpoints;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;

    fn of_provider(voice_id: &str) -> ProviderVoice {
        ProviderVoice {
            provider: ProviderId("test".to_owned()),
            set: None,
            voice_id: voice_id.to_owned(),
        }
    }

    fn image(id: u64) -> Asset {
        Asset {
            correction: Default::default(),
            id: AssetId(id),
            name: format!("{id}.png"),
            blob: BlobHash::of(b"image"),
            user_media: true,
            made_with: Vec::new(),
            spec: MediaSpec::Image(ImageSpec {
                width: 64,
                height: 48,
                codec: "png".to_owned(),
            }),
        }
    }

    #[test]
    fn every_text_is_legible() {
        let empty = project();
        let mut full = project();
        let recording = Asset {
            id: AssetId(3),
            name: "mara.wav".to_owned(),
            spec: MediaSpec::Audio(AudioSpec {
                codec: "pcm_s16le".to_owned(),
                channels: 1,
                sample_rate: 48_000,
                duration: Rational::whole(6),
            }),
            ..image(3)
        };
        full.assets = vec![image(1), image(2), recording];
        let voices = [
            ("Mara", Some("Low and slow"), true),
            ("Narrator", None, false),
        ];
        full.voices = (1..)
            .zip(voices)
            .map(|(id, (name, description, is_heard))| Voice {
                id: VoiceId(id),
                name: name.to_owned(),
                description: description.map(str::to_owned),
                references: Vec::from_iter(is_heard.then_some(VoiceReference {
                    asset: AssetId(3),
                    range: Some(TimeRange {
                        start: Rational::ZERO,
                        end: Rational::whole(2),
                    }),
                })),
                bindings: Vec::new(),
            })
            .collect();
        let ready_made = of_provider("bram");
        full.voices[0].bindings = vec![VoiceBinding {
            voice: ready_made.clone(),
            made: VoiceMade::ReadyMade,
        }];
        let (other, permission) = (CloneGap::OtherAccount, "user_read".to_owned());
        let gaps = [
            (1, None),
            (1, Some(other)),
            (1, Some(CloneGap::AccountNotAllowed { permission })),
            // Of a Voice that was deleted.
            (9, None),
        ];
        for (index, (of, _)) in gaps.iter().enumerate() {
            let voice = of_provider(&format!("clone {index}"));
            let account = AccountHash::of(&voice.provider, "ada");
            if *of == 1 {
                let made = VoiceMade::Cloned { account };
                let voice = voice.clone();
                full.voices[0].bindings.push(VoiceBinding { voice, made });
            }
            full.clones.push(VoiceClone {
                account,
                voice,
                name: "Mara".to_owned(),
                verified: true,
                cloned_from: VoiceId(*of),
            });
        }
        let listed = [ready_made, of_provider("ada")].map(|voice| ReadyMadeVoice {
            name: voice.voice_id.clone(),
            voice,
            description: Some("A calm voice".to_owned()),
            has_sample: true,
        });
        let answer = |command: &Command| match command {
            Command::ListVoices { .. } => Reply::Voices {
                voices: Vec::new(),
                clones: full
                    .clones
                    .iter()
                    .zip(&gaps)
                    .map(|(clone, (_, gap))| CloneStanding {
                        clone: clone.clone(),
                        gap: gap.clone(),
                    })
                    .collect(),
            },
            Command::ListProviderVoices { provider } => Reply::ProviderVoices {
                provider: provider.clone(),
                voices: listed.to_vec(),
            },
            other => panic!("unexpected {other:?}"),
        };
        let crop = Some(Crop {
            x: 0,
            y: 0,
            width: 32,
            height: 48,
        });
        let references = [(1, crop), (2, None)].map(|(asset, crop)| CharacterReference {
            asset: AssetId(asset),
            crop,
        });
        let cast = [("Ana", references.to_vec()), ("Bo", Vec::new())];
        full.characters = (1..)
            .zip(cast)
            .map(|(id, (name, references))| Character {
                voice: (id == 1).then_some(VoiceId(1)),
                id: CharacterId(id),
                name: name.to_owned(),
                references,
            })
            .collect();
        let ana = CharacterId(1);
        let speech = SpeechLimits {
            own_voices: Some(VoiceSet::default()),
            references: 1,
            ..SpeechLimits::default()
        };
        let endpoint = |id, capability| EndpointDescriptor {
            limits: Limits {
                speech: speech.clone(),
                ..Limits::default()
            },
            ..EndpointDescriptor::new(id, "test", "a-model", "1", &[capability])
        };
        let capabilities = [Capability::TextToSpeech, Capability::VoiceClone];
        let endpoints = capabilities.map(|c| (c, vec![endpoint("test/a", c)]));
        let endpoints = Endpoints::from_iter(endpoints);
        let going = Cloning {
            voice: VoiceId(2),
            provider: ProviderId("test".to_owned()),
            state: "In progress",
            cancel: Some(jobs::Ask::Cancel(JobRecordId(1))),
        };

        for (project, name, selected) in [
            (&empty, "", None),
            (&full, "Bo", None),
            (&full, "", Some((ana, 0))),
        ] {
            assert_legible_everywhere(|ui| {
                let registry = Arc::new(TextureRegistry::new());
                let mut viewport = Viewport::new(registry, None, ui.ctx());
                let mut panel = CharactersPanel {
                    new: Adding::of(name),
                    selected,
                    voices: Voices::asking(name, selected.map(|_| &project.voices[0])),
                    ..CharactersPanel::default()
                };
                let (at, id) = (panel.at_providers(), ProjectId(1));
                let mut asked = Vec::new();
                at.sync(id, project, &mut |command| {
                    asked.push(answer(&command));
                    Ticket(asked.len() as u64)
                });
                for (ticket, reply) in (1..).zip(asked) {
                    assert!(at.answered(Ticket(ticket), &Ok(reply)));
                }
                at.event(&Event::VoiceCloningFinished {
                    project: id,
                    voice: VoiceId(1),
                    outcome: CloningOutcome::Failed {
                        reason: "It is too short".to_owned(),
                        failure: None,
                    },
                });
                let shown = Shown {
                    endpoints: &endpoints,
                    going: vec![going.clone()],
                    asked: Vec::new(),
                };
                panel.show(ui, project, &shown, &mut viewport);
            });
        }
    }
}
