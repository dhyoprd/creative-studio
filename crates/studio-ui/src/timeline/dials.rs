//! Numbers that are dragged, typed or stepped with the arrow keys. Each of
//! these asks for the change once: a drag when it ends, and Escape abandons it.

use egui::{DragValue, Id, Key, Response, Ui, WidgetInfo};

/// The drag under way on one of them.
#[derive(Debug, Default)]
pub(crate) struct Dials {
    held: Option<Held>,
}

#[derive(Debug)]
struct Held {
    id: Id,
    /// Where letting go would leave it.
    value: f64,
}

impl Dials {
    /// Draws `number`, made for the value it is given, for what is called
    /// `name`. Returns what the user made of `value`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        name: &str,
        value: f64,
        number: impl FnOnce(&mut f64) -> DragValue<'_>,
    ) -> Option<f64> {
        let id = ui.make_persistent_id(name);
        let held = self.held.as_ref().filter(|held| held.id == id);
        let mut shown = held.map_or(value, |held| held.value);
        let drawn = number(&mut shown).update_while_editing(false);
        let response = ui.push_id(id, |ui| ui.add(drawn)).inner;
        response.widget_info(|| WidgetInfo::slider(true, shown, name));
        let asked = self.follow(ui, id, &response, shown);
        response.on_hover_text(name);
        asked.filter(|&asked| asked != value)
    }

    fn follow(&mut self, ui: &Ui, id: Id, response: &Response, shown: f64) -> Option<f64> {
        if response.dragged() {
            self.held = Some(Held { id, value: shown });
            return None;
        }
        if let Some(held) = self.held.take_if(|held| held.id == id) {
            // Escape ends any drag.
            let escaped = ui.input(|i| i.key_pressed(Key::Escape));
            return (!escaped).then_some(held.value);
        }
        response.changed().then_some(shown)
    }
}
