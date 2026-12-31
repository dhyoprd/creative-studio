//! Renaming something where its name stands.

use egui::{TextEdit, Ui};

use crate::legible;
use crate::words::sentence;

/// The one thing of a panel that is being renamed, if any.
#[derive(Debug)]
pub(crate) struct Renaming<T> {
    typed: Option<Typed<T>>,
}

#[derive(Debug)]
struct Typed<T> {
    of: T,
    text: String,
    /// The text box has not taken focus yet.
    fresh: bool,
}

impl<T> Default for Renaming<T> {
    fn default() -> Renaming<T> {
        Renaming { typed: None }
    }
}

impl<T: PartialEq + std::fmt::Debug> Renaming<T> {
    /// Starts with the name that `of` has now.
    pub(crate) fn start(&mut self, of: T, name: &str) {
        self.typed = Some(Typed {
            of,
            text: name.to_owned(),
            fresh: true,
        });
    }

    pub(crate) fn is_of(&self, of: &T) -> bool {
        self.typed.as_ref().is_some_and(|typed| typed.of == *of)
    }

    /// While `of` is being renamed, its text box in place of its name.
    /// Returns the new name once the user commits one; Escape or an unchanged
    /// name ends it without. While `check` has something against the name, it
    /// says so and the box stays.
    pub(crate) fn name_box(
        &mut self,
        ui: &mut Ui,
        of: &T,
        current: &str,
        check: impl Fn(&str) -> Result<(), String>,
    ) -> Option<String> {
        let typed = self.typed.as_mut().filter(|typed| typed.of == *of)?;
        let response = ui.add(
            TextEdit::singleline(&mut typed.text)
                .id_salt(("rename", format!("{of:?}")))
                .hint_text("New name")
                .desired_width(ui.available_width().min(160.0)),
        );
        if typed.fresh {
            response.request_focus();
            // So that typing replaces the old name.
            let mut state = TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(typed.text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), response.id);
            typed.fresh = false;
        }
        let (cancelled, entered) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::Escape),
                input.key_pressed(egui::Key::Enter),
            )
        });
        if cancelled {
            self.typed = None;
            return None;
        }
        let checked = check(&typed.text);
        if let Err(why) = &checked {
            ui.colored_label(legible::error(ui.visuals()), sentence(why));
            if response.lost_focus() && entered {
                response.request_focus();
            }
            return None;
        }
        if !response.lost_focus() {
            return None;
        }
        let finished = self.typed.take()?;
        (finished.text != current).then_some(finished.text)
    }
}
