//! Text boxes that ask for a change once: a box being typed into keeps its
//! text here until it lets go, and only then hands it over, so that one edit
//! is one undo step.

use egui::{Id, Role, TextEdit, Ui, WidgetInfo};

/// What is typed into a box that has not yet let go. Only one box is typed
/// into at a time.
#[derive(Debug, Default)]
pub(crate) struct Drafts {
    typed: Option<Draft>,
}

#[derive(Debug)]
struct Draft {
    id: Id,
    text: String,
}

/// How a box takes its text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Free text, over several lines.
    Prose,
    /// A short value, all of which is selected when the box is entered so
    /// that typing replaces it.
    Value,
}

impl Drafts {
    /// A box showing `current` until it is typed into. What was typed is
    /// returned once the box lets go, if it differs from `current`.
    pub(crate) fn text_box(
        &mut self,
        ui: &mut Ui,
        id: Id,
        label: &str,
        current: &str,
        kind: Entry,
    ) -> Option<String> {
        let mut text = match &self.typed {
            Some(draft) if draft.id == id => draft.text.clone(),
            _ => current.to_owned(),
        };
        let edit = match kind {
            Entry::Prose => TextEdit::multiline(&mut text).desired_rows(3),
            Entry::Value => TextEdit::singleline(&mut text),
        };
        let response = ui.add(edit.id(id).desired_width(f32::INFINITY));
        let role = match kind {
            Entry::Prose => Role::MultilineTextInput,
            Entry::Value => Role::TextInput,
        };
        response.widget_info(|| WidgetInfo::labeled(role, true, label));
        if response.gained_focus() && kind == Entry::Value {
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
        if response.changed() {
            self.typed = Some(Draft { id, text });
            return None;
        }
        if response.lost_focus()
            && let Some(draft) = self.typed.take_if(|draft| draft.id == id)
        {
            return (draft.text != current).then_some(draft.text);
        }
        None
    }

    /// Drops what is typed into a box that is no longer drawn, or has let
    /// go. Called once all the boxes of a frame are drawn.
    pub(crate) fn settle(&mut self, ui: &Ui) {
        if let Some(draft) = &self.typed
            && !ui.memory(|memory| memory.has_focus(draft.id))
        {
            self.typed = None;
        }
    }

    /// Drops what is being typed, and says whether anything was.
    pub(crate) fn forget(&mut self) -> bool {
        self.typed.take().is_some()
    }
}
