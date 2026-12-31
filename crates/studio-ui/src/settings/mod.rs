//! The Settings window: what belongs to the user and not to a project. It
//! opens with or without a project, stays open whatever happens to that
//! project, and has a page for each subject.
//!
//! Its requests may wait for the user to unlock their credential store or for
//! a Provider to answer, so all of them go through [`Send`], which sends them
//! aside.

mod models;
mod parts;
mod providers;

use egui::{Context, ScrollArea};
use studio_core::Error;
use studio_core::api::{Command, EngineEvent, Reply};

use crate::client::Ticket;
use crate::reach;
use crate::summoned::Summoned;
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
    window: Summoned,
    page: Page,
    providers: ProvidersPage,
    models: ModelsPage,
}

impl Settings {
    pub(crate) fn new() -> Settings {
        Settings {
            window: Summoned::default(),
            page: Page::Providers,
            providers: ProvidersPage::default(),
            models: ModelsPage::default(),
        }
    }

    /// Opens the window, or brings it to the front if it is open. Either way
    /// what it shows is asked for again, as the user may have unlocked or
    /// changed something meanwhile.
    pub(crate) fn summon(&mut self, send: &mut Send<'_>) {
        self.window.summon();
        self.ask(send);
    }

    /// Opens the window on the Models page.
    pub(crate) fn summon_models(&mut self, send: &mut Send<'_>) {
        if self.page != Page::Models {
            self.leave();
            self.page = Page::Models;
        }
        self.summon(send);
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
        if self.window.escaped(ctx) {
            if self.providers.keep_keys() || self.models.refuse() {
                // The answer to its question, and no more.
            } else if self.providers.forget_typed() {
                // The keyboard stays with this window.
                self.window.summon();
            } else {
                self.close();
            }
        }
        let Settings {
            window,
            page,
            providers,
            models,
        } = self;
        let before = *page;
        let closed = window.show(ctx, "settings", "Settings", |ui, summoned| {
            ui.horizontal(|ui| {
                for each in Page::ALL {
                    let tab = ui.selectable_value(page, each, each.title());
                    if tab.clicked() || (summoned && each == *page) {
                        tab.request_focus();
                    }
                }
            });
            ui.separator();
            ScrollArea::vertical()
                .id_salt(page.title())
                .auto_shrink(false)
                .show(ui, |ui| {
                    match page {
                        Page::Providers => providers.show(ui, send),
                        Page::Models => models.show(ui, send),
                    }
                    reach::follow(ui);
                });
        });
        if closed {
            self.close();
        } else if self.page != before {
            self.leave();
            self.ask(send);
        }
    }

    fn close(&mut self) {
        self.window.close();
        self.leave();
    }

    /// Takes back what was typed or asked and not answered.
    fn leave(&mut self) {
        self.providers.leave();
        self.models.leave();
    }
}
