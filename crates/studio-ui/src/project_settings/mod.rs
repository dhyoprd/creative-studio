//! The Project Settings window: the rules of the open project, which every
//! change of goes through the API as any other edit of it. What belongs to
//! the user and not to a project is in the Settings window instead.

mod routing_policy;

use egui::Context;
use studio_core::api::Event;
use studio_core::{Project, RoutingPolicy, Spend};

use crate::inspector::Endpoints;
use crate::summoned::Summoned;
use routing_policy::RoutingPolicyPage;
pub(crate) use routing_policy::preset_name;

/// A page of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    RoutingPolicy,
}

impl Page {
    const ALL: [Page; 1] = [Page::RoutingPolicy];

    fn title(self) -> &'static str {
        match self {
            Page::RoutingPolicy => "Routing Policy",
        }
    }
}

/// What one frame of the window asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// The Routing Policy after each edit, in the order they were made.
    pub(crate) policies: Vec<RoutingPolicy>,
    /// Why something the user typed was refused before it was ever sent.
    pub(crate) refused: Option<String>,
}

/// The window's own state. It goes with the project that is open.
pub(crate) struct ProjectSettings {
    window: Summoned,
    page: Page,
    routing_policy: RoutingPolicyPage,
    /// What the project spent, as last heard.
    spend: Option<Spend>,
    /// `spend` may have changed since it was last asked for.
    spend_is_old: bool,
    /// The answer of what was spent is on its way.
    asking: bool,
}

impl ProjectSettings {
    pub(crate) fn new() -> ProjectSettings {
        ProjectSettings {
            window: Summoned::default(),
            page: Page::RoutingPolicy,
            routing_policy: RoutingPolicyPage::default(),
            spend: None,
            spend_is_old: true,
            asking: false,
        }
    }

    /// Opens the window, or brings it to the front if it is open.
    pub(crate) fn summon(&mut self) {
        self.window.summon();
    }

    /// Takes in an event of the project.
    pub(crate) fn event(&mut self, event: &Event) {
        self.spend_is_old |= matches!(event, Event::JobUpdated { .. });
    }

    /// Whether to ask now what the project spent. However many Jobs change,
    /// one question is under way at a time, and none while nobody looks.
    pub(crate) fn asks_for_spend(&mut self) -> bool {
        let ask = self.window.is_open() && self.spend_is_old && !self.asking;
        if ask {
            self.spend_is_old = false;
            self.asking = true;
        }
        ask
    }

    /// Takes in the answer to that: what was spent, or `None` if it failed.
    pub(crate) fn told_spend(&mut self, spend: Option<Spend>) {
        self.asking = false;
        self.spend = spend.or(self.spend);
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        project: &Project,
        endpoints: &Endpoints,
    ) -> Outcome {
        let mut out = Outcome::default();
        if self.window.escaped(ctx) {
            if self.routing_policy.forget_typed() {
                // The keyboard stays with this window.
                self.window.summon();
            } else {
                self.close();
            }
        }
        let ProjectSettings {
            window,
            page,
            routing_policy,
            spend,
            ..
        } = self;
        let title = format!("Project Settings: {}", project.name);
        let closed = window.show(ctx, "project settings", &title, |ui, summoned| {
            ui.horizontal(|ui| {
                for each in Page::ALL {
                    let tab = ui.selectable_value(page, each, each.title());
                    if summoned && each == *page {
                        tab.request_focus();
                    }
                }
            });
            ui.separator();
            match page {
                Page::RoutingPolicy => {
                    let policy = &project.routing_policy;
                    routing_policy.show(ui, policy, endpoints, spend.as_ref(), &mut out);
                }
            }
        });
        if closed {
            self.close();
        }
        out
    }

    fn close(&mut self) {
        self.window.close();
        self.routing_policy.forget_typed();
    }
}
