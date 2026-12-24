//! A window that is asked for and stays until it is closed, such as the
//! Settings. It is a window inside the workspace's own, like the other
//! dialogs, and not one of the desktop's: eframe 0.38 gives AccessKit to an
//! app's first window alone, so a screen reader would find nothing in a
//! second one.

use egui::{Context, Id, Key, LayerId, Modifiers, Order, Popup, Ui, Window};

/// Whether such a window is open, and who has the keyboard.
#[derive(Debug, Default)]
pub(crate) struct Summoned {
    open: bool,
    /// It was asked for: it comes to the front and takes the keyboard.
    summoned: bool,
    /// Whether an Escape would be meant for this window, as the last frame
    /// left the keyboard. egui takes the focus away before a frame that has
    /// an Escape is drawn.
    takes_escape: bool,
}

impl Summoned {
    /// Opens the window, or brings it to the front if it is open.
    pub(crate) fn summon(&mut self) {
        self.open = true;
        self.summoned = true;
    }

    pub(crate) fn close(&mut self) {
        *self = Summoned::default();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether the user pressed Escape in this window. Its owner then drops
    /// what is half done in it, and [`Summoned::summon`]s it again to keep the
    /// keyboard here, or closes it.
    pub(crate) fn escaped(&self, ctx: &Context) -> bool {
        self.open
            && self.takes_escape
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    }

    /// Draws the window if it is open, titled `title`, with `add` drawing what
    /// is in it. `add` is told whether the window was just summoned, and then
    /// gives the keyboard to its first widget. Says whether the user closed
    /// it.
    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        id: &'static str,
        title: &str,
        add: impl FnOnce(&mut Ui, bool),
    ) -> bool {
        if !self.open {
            return false;
        }
        let id = Id::unique(id);
        let layer = LayerId::new(Order::Middle, id);
        let summoned = std::mem::take(&mut self.summoned);
        if summoned {
            ctx.move_to_top(layer);
        }
        let mut open = true;
        Window::new(title)
            .id(id)
            .open(&mut open)
            .collapsible(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size([560.0, 440.0])
            .vscroll(true)
            .show(ctx, |ui| add(ui, summoned));
        let keyboard = ctx.memory(|memory| memory.focused());
        let elsewhere = keyboard
            .and_then(|widget| ctx.read_response(widget))
            .is_some_and(|widget| widget.layer_id != layer);
        self.takes_escape = !elsewhere && !Popup::is_any_open(ctx);
        !open
    }
}
