//! The box for the name of something about to be added to the project, and what
//! is wrong with the name.

use std::fmt::Display;

use egui::{Align, Layout, Role, TextEdit, Ui, WidgetInfo};

use crate::legible;
use crate::words::sentence;

#[derive(Debug, Default)]
pub(super) struct Adding {
    name: String,
    /// The user tried to add one with this name, which says why it can't be.
    tried: bool,
}

impl Adding {
    /// The box with `name` in it.
    #[cfg(test)]
    pub(super) fn of(name: &str) -> Adding {
        Adding {
            name: name.to_owned(),
            tried: false,
        }
    }

    /// Draws the box of a new `what`, such as a Voice. Returns its name, as
    /// `check` has it kept, once the user adds it.
    pub(super) fn show<Problem: Display>(
        &mut self,
        ui: &mut Ui,
        what: &str,
        check: impl FnOnce(&str) -> Result<String, Problem>,
    ) -> Option<String> {
        let name = check(&self.name);
        let mut made = None;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut added = ui.button(format!("Add {what}")).clicked();
                let edit = TextEdit::singleline(&mut self.name)
                    .id_salt(("new", what))
                    .hint_text("Name")
                    .desired_width(f32::INFINITY);
                let response = ui.add(edit);
                let label = format!("{what} name");
                response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
                self.tried &= !response.changed();
                let entered = ui.input(|input| input.key_pressed(egui::Key::Enter));
                added |= response.lost_focus() && entered;
                if !added {
                    return;
                }
                match &name {
                    Ok(name) => {
                        made = Some(name.clone());
                        self.name.clear();
                    }
                    Err(_) => self.tried = true,
                }
                response.request_focus();
            });
        });
        let is_typed = !self.name.trim().is_empty();
        if let Err(problem) = name
            && (is_typed || self.tried)
        {
            let why = sentence(&problem.to_string());
            ui.colored_label(legible::error(ui.visuals()), why);
        }
        made
    }
}
