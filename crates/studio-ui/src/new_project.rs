//! The form that creates a project: where, what it is called, its Edit Rate
//! and its primary Format.

use std::path::PathBuf;

use egui::{Context, Window};
use studio_core::api::Command;
use studio_core::{EditRate, Format};

use crate::dialogs::Dialogs;

/// The Edit Rates on offer, by what they are called.
const RATES: [(&str, u32, u32); 5] = [
    ("24 fps", 24, 1),
    ("25 fps", 25, 1),
    ("30 fps", 30, 1),
    ("29.97 fps", 30000, 1001),
    ("60 fps", 60, 1),
];

/// The Formats on offer, by what they are called.
const FORMATS: [(&str, u32, u32); 4] = [
    ("Vertical 9:16 (1080×1920)", 1080, 1920),
    ("Landscape 16:9 (1920×1080)", 1920, 1080),
    ("Square 1:1 (1080×1080)", 1080, 1080),
    ("Portrait 4:5 (1080×1350)", 1080, 1350),
];

/// What the form came to this frame.
pub(crate) enum Filled {
    /// Still being filled in.
    Open,
    Cancelled,
    /// Done: the command that creates the project.
    Create(Command),
}

#[derive(Debug)]
pub(crate) struct NewProject {
    name: String,
    folder: Option<PathBuf>,
    rate: usize,
    format: usize,
}

impl NewProject {
    /// An empty form, whose folder dialog opens at `folder`.
    pub(crate) fn new(folder: Option<PathBuf>) -> NewProject {
        NewProject {
            name: String::new(),
            folder,
            rate: 0,
            format: 0,
        }
    }

    pub(crate) fn show(&mut self, ctx: &Context, dialogs: &dyn Dialogs) -> Filled {
        let mut filled = Filled::Open;
        let mut open = true;
        Window::new("New Project")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("new_project")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.name).hint_text("Project name"),
                        );
                        ui.end_row();

                        ui.label("Folder");
                        ui.horizontal(|ui| {
                            if ui.button("Choose folder…").clicked() {
                                let picked = dialogs.pick_folder(
                                    "Where to create the project",
                                    self.folder.as_deref(),
                                );
                                self.folder = picked.or(self.folder.take());
                            }
                            match &self.folder {
                                Some(folder) => ui.label(folder.display().to_string()),
                                None => ui.weak("No folder chosen"),
                            };
                        });
                        ui.end_row();

                        let label = ui.label("Edit Rate").id;
                        choose(ui, label, &mut self.rate, RATES.map(|(name, ..)| name));
                        ui.end_row();

                        let label = ui.label("Format").id;
                        choose(ui, label, &mut self.format, FORMATS.map(|(name, ..)| name));
                        ui.end_row();
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    let command = self.command();
                    if ui
                        .add_enabled(command.is_some(), egui::Button::new("Create"))
                        .clicked()
                        && let Some(command) = command
                    {
                        filled = Filled::Create(command);
                    }
                    if ui.button("Cancel").clicked() {
                        filled = Filled::Cancelled;
                    }
                });
            });
        if open { filled } else { Filled::Cancelled }
    }

    /// The command this form makes, once it is complete.
    fn command(&self) -> Option<Command> {
        let name = self.name.trim();
        let (_, num, den) = RATES[self.rate];
        let (_, width, height) = FORMATS[self.format];
        (!name.is_empty()).then_some(())?;
        Some(Command::CreateProject {
            path: self.folder.clone()?,
            name: name.to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(num, den).ok()?,
            primary_format: Format::new(width, height).ok()?,
        })
    }
}

/// A drop-down of `names`, named for a screen reader by the label beside it.
fn choose<const N: usize>(
    ui: &mut egui::Ui,
    label: egui::Id,
    chosen: &mut usize,
    names: [&str; N],
) {
    egui::ComboBox::from_id_salt(label)
        .selected_text(names[*chosen])
        .show_ui(ui, |ui| {
            for (index, name) in names.iter().enumerate() {
                ui.selectable_value(chosen, index, *name);
            }
        })
        .response
        .labelled_by(label);
}
