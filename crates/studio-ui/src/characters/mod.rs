//! The Characters panel: the project's cast, each with the images that show
//! it. It draws a [`Project`] and hands back what the user asked for; it sends
//! nothing itself.

mod crop;
mod edit;
mod picture;
mod suggestion;
mod uses;

use egui::{Align, Label, Layout, Rect, RichText, Role, TextEdit, Ui, WidgetInfo};
use studio_core::{Asset, AssetId, Character, CharacterId, CharacterReference, MediaKind, Project};

use crate::Panel;
use crate::assets;
use crate::drafts::Drafts;
use crate::legible::{self, aside};
use crate::naming::Renaming;
use crate::reach;
use crate::rows::{action, row, slot};
use crate::selection::Selection;
use crate::viewport::Viewport;
use crate::words::sentence;

use self::crop::{Cropped, Drawing};
pub(crate) use self::edit::Edit;
pub(crate) use self::picture::Picture;
pub(crate) use self::suggestion::Suggestions;

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) edit: Option<Edit>,
    /// Why something the user tried can't be.
    pub(crate) refused: Option<String>,
    /// The user wants to see to the Models.
    pub(crate) models: bool,
    /// Where the user wants to go.
    pub(crate) select: Option<Selection>,
}

/// A reference, by its place among those of its Character.
type Place = (CharacterId, usize);

/// What a dragged row carries.
#[derive(Debug, Clone, Copy)]
struct Dragged(Place);

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct CharactersPanel {
    /// The name of the Character about to be added.
    new: String,
    /// The user tried to add one with this name, which says why it can't be.
    tried: bool,
    renaming: Renaming<CharacterId>,
    /// The reference whose picture is shown.
    selected: Option<Place>,
    drafts: Drafts,
    drawing: Drawing,
    /// The Character that the user is asked about before it is deleted.
    deleting: Option<CharacterId>,
    pub(crate) picture: Picture,
    pub(crate) suggestions: Suggestions,
}

impl CharactersPanel {
    /// Draws the panel for `project`, with pictures from `viewport`.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        viewport: &mut Viewport,
    ) -> Outcome {
        let mut out = Outcome::default();
        ui.style_mut().interaction.selectable_labels = false;
        self.adding(ui, project, &mut out);
        ui.separator();
        if project.characters.is_empty() {
            ui.centered_and_justified(|ui| ui.heading(Panel::Characters.empty_heading()));
            return out;
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for character in &project.characters {
                    let frame = egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.header(ui, project, character, &mut out);
                        self.references(ui, project, character, viewport, &mut out);
                        let to = uses::show(ui, project, character.id, &character.name);
                        out.select = to.or(out.select);
                        if !character.references.is_empty() {
                            self.suggestion(ui, project, character, &mut out);
                        }
                    });
                    if let Some(asset) = assets::drop_target(ui, frame.response.rect) {
                        add(project, character, asset, &mut out);
                    }
                    ui.add_space(4.0);
                }
                reach::follow(ui);
            });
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

    /// The box for the name of a new Character, and what is wrong with it.
    fn adding(&mut self, ui: &mut Ui, project: &Project, out: &mut Outcome) {
        let name = project.character_name(None, &self.new);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut added = ui.button("Add Character").clicked();
                let edit = TextEdit::singleline(&mut self.new)
                    .hint_text("Name")
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                response
                    .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Character name"));
                self.tried &= !response.changed();
                let entered = ui.input(|input| input.key_pressed(egui::Key::Enter));
                added |= response.lost_focus() && entered;
                if !added {
                    return;
                }
                match &name {
                    Ok(name) => {
                        out.edit = Some(Edit::Create { name: name.clone() });
                        self.new.clear();
                    }
                    Err(_) => self.tried = true,
                }
                response.request_focus();
            });
        });
        let is_typed = !self.new.trim().is_empty();
        if let Err(problem) = name
            && (is_typed || self.tried)
        {
            let why = sentence(&problem.to_string());
            ui.colored_label(legible::error(ui.visuals()), why);
        }
    }

    fn header(&mut self, ui: &mut Ui, project: &Project, character: &Character, out: &mut Outcome) {
        let id = character.id;
        // A click on Rename is over before its text box takes focus.
        let renaming = self.renaming.is_of(&id);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let title = format!("“{}”", character.name);
                if action(ui, "Delete", &format!("Delete Character {title}")).clicked() {
                    match uses::of(project, id).next() {
                        Some(_) => self.deleting = Some(id),
                        None => out.edit = Some(Edit::Delete(id)),
                    }
                }
                if action(ui, "Rename", &format!("Rename Character {title}")).clicked() {
                    self.renaming.start(id, &character.name);
                }
                add_menu(ui, project, character, out);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if !renaming {
                        ui.add(Label::new(RichText::new(&character.name).strong()).truncate());
                    }
                });
            });
        });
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

    /// Says which Shots lose `character`, and deletes it if that is all right.
    fn ask_to_delete(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        character: &Character,
        out: &mut Outcome,
    ) {
        let shots: Vec<_> = uses::of(project, character.id)
            .map(|(shot, _)| format!("“{}”", shot.name))
            .collect();
        ui.label(format!(
            "Delete {}? Used in {}, which then won't run until it is taken out there.",
            character.name,
            shots.join(", ")
        ));
        ui.horizontal(|ui| {
            let title = format!("“{}”", character.name);
            let delete = action(ui, "Delete", &format!("Delete {title} all the same"));
            let keep = action(ui, "Keep", &format!("Keep {title}"));
            if delete.clicked() {
                out.edit = Some(Edit::Delete(character.id));
            }
            let escaped = ui.input(|input| input.key_pressed(egui::Key::Escape));
            if delete.clicked() || keep.clicked() || escaped {
                self.deleting = None;
            }
        });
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

/// Every image of the project, to be added without dragging it.
fn add_menu(ui: &mut Ui, project: &Project, character: &Character, out: &mut Outcome) {
    let images = || {
        let assets = project.assets.iter();
        assets.filter(|asset| asset.kind() == MediaKind::Image)
    };
    let menu = ui.menu_button(RichText::new("Add").small(), |ui| {
        if images().next().is_none() {
            ui.weak("The project has no images yet");
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for asset in images() {
                if ui.button(&asset.name).clicked() {
                    add(project, character, asset.id, out);
                }
            }
        });
    });
    let label = format!("Add an image to “{}”", character.name);
    (menu.response).widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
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
    let others = rows.iter().enumerate().filter(|(index, _)| *index != from);
    let others: Vec<_> = others.map(|(_, rect)| rect).collect();
    let (to, line) = slot(&others, at.y, area);
    if released {
        egui::DragAndDrop::clear_payload(ctx);
        return Some((from, to));
    }
    let color = ui.visuals().selection.stroke.color;
    ui.painter().rect_filled(line, 1.0, color);
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use studio_core::{BlobHash, Crop, ImageSpec, MediaSpec};
    use studio_render::TextureRegistry;

    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;

    fn image(id: u64) -> Asset {
        Asset {
            id: AssetId(id),
            name: format!("{id}.png"),
            blob: BlobHash::of(b"image"),
            user_media: true,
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
        full.assets = vec![image(1), image(2)];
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
                id: CharacterId(id),
                name: name.to_owned(),
                references,
            })
            .collect();
        let ana = CharacterId(1);

        for (project, name, selected) in [
            (&empty, "", None),
            (&full, "Bo", None),
            (&full, "", Some((ana, 0))),
        ] {
            assert_legible_everywhere(|ui| {
                let registry = Arc::new(TextureRegistry::new());
                let mut viewport = Viewport::new(registry, None, ui.ctx());
                let mut panel = CharactersPanel {
                    new: name.to_owned(),
                    selected,
                    ..CharactersPanel::default()
                };
                panel.show(ui, project, &mut viewport);
            });
        }
    }
}
