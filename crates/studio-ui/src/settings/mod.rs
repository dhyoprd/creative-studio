//! The Settings window: what belongs to the user and not to a project. It
//! opens with or without a project, stays open whatever happens to that
//! project, and has a page for each subject.
//!
//! It is a window inside the workspace's own, like the other dialogs, and not
//! one of the desktop's: eframe 0.38 gives AccessKit to an app's first window
//! alone, so a screen reader would find nothing in a second one.
//!
//! Its requests may wait for the user to unlock their credential store or for
//! a Provider to answer, so all of them go through [`Send`], which sends them
//! aside.

mod models;
mod parts;
mod providers;

use egui::{Context, Id, Key, LayerId, Modifiers, Order, Popup, ScrollArea, Window};
use studio_core::Error;
use studio_core::api::{Command, EngineEvent, Reply};

use crate::client::Ticket;
use crate::reach;
use models::ModelsPage;
use providers::ProvidersPage;

/// Sends a command aside, and returns what its answer will be known by.
pub(crate) type Send<'a> = dyn FnMut(Command) -> Ticket + 'a;

/// A page of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Providers,
    Models,
}

impl Page {
    const ALL: [Page; 2] = [Page::Providers, Page::Models];

    fn title(self) -> &'static str {
        match self {
            Page::Providers => "Providers",
            Page::Models => "Models",
        }
    }
}

pub(crate) struct Settings {
    open: bool,
    /// The window was asked for: it comes to the front and takes the keyboard.
    summoned: bool,
    /// Whether an Escape would be meant for this window, as the last frame
    /// left the keyboard. egui takes the focus away before a frame that has
    /// an Escape is drawn.
    takes_escape: bool,
    page: Page,
    providers: ProvidersPage,
    models: ModelsPage,
}

impl Settings {
    pub(crate) fn new() -> Settings {
        Settings {
            open: false,
            summoned: false,
            takes_escape: false,
            page: Page::Providers,
            providers: ProvidersPage::default(),
            models: ModelsPage::default(),
        }
    }

    /// Opens the window, or brings it to the front if it is open. Either way
    /// what it shows is asked for again, as the user may have unlocked or
    /// changed something meanwhile.
    pub(crate) fn summon(&mut self, send: &mut Send<'_>) {
        self.open = true;
        self.summoned = true;
        self.ask(send);
    }

    /// Asks for what the page in front shows. The others wait until they are
    /// looked at: asking for the keys may make the system ask for a password.
    fn ask(&mut self, send: &mut Send<'_>) {
        match self.page {
            Page::Providers => self.providers.ask(send),
            Page::Models => self.models.ask(send),
        }
    }

    /// Takes in what the engine says of itself, whether the window is open or
    /// not.
    pub(crate) fn event(&mut self, event: &EngineEvent) {
        self.providers.event(event);
        self.models.event(event);
    }

    /// Takes in the answer to a request this window sent.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: Result<Reply, Error>) {
        // Each page knows its own tickets.
        self.providers.answered(ticket, result.clone());
        self.models.answered(ticket, result);
    }

    /// Whether something the user asked to be kept or deleted is still on
    /// its way, which closing the app should wait for.
    pub(crate) fn is_changing(&self) -> bool {
        self.providers.is_changing() || self.models.is_changing()
    }

    pub(crate) fn show(&mut self, ctx: &Context, send: &mut Send<'_>) {
        if !self.open {
            return;
        }
        if self.takes_escape
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            if self.providers.keep_keys() || self.models.refuse() {
                // The answer to its question, and no more.
            } else if self.providers.forget_typed() {
                // The keyboard stays with this window.
                self.summoned = true;
            } else {
                self.close();
                return;
            }
        }

        let id = Id::unique("settings");
        let layer = LayerId::new(Order::Middle, id);
        let summoned = std::mem::take(&mut self.summoned);
        if summoned {
            ctx.move_to_top(layer);
        }
        let mut open = true;
        let before = self.page;
        Window::new("Settings")
            .id(id)
            .open(&mut open)
            .collapsible(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size([560.0, 560.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for page in Page::ALL {
                        let tab = ui.selectable_value(&mut self.page, page, page.title());
                        if tab.clicked() || (summoned && page == self.page) {
                            tab.request_focus();
                        }
                    }
                });
                ui.separator();
                ScrollArea::vertical()
                    .id_salt(self.page.title())
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        match self.page {
                            Page::Providers => self.providers.show(ui, send),
                            Page::Models => self.models.show(ui, send),
                        }
                        reach::follow(ui);
                    });
            });
        if !open {
            self.close();
            return;
        }
        if self.page != before {
            self.leave();
            self.ask(send);
        }
        let keyboard = ctx.memory(|memory| memory.focused());
        let elsewhere = keyboard
            .and_then(|widget| ctx.read_response(widget))
            .is_some_and(|widget| widget.layer_id != layer);
        self.takes_escape = !elsewhere && !Popup::is_any_open(ctx);
    }

    fn close(&mut self) {
        self.open = false;
        self.takes_escape = false;
        self.leave();
    }

    /// Takes back what was typed or asked and not answered.
    fn leave(&mut self) {
        self.providers.leave();
        self.models.leave();
    }
}
