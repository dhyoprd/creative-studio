//! The Project Settings window: the rules of the open project, which every
//! change of goes through the API as any other edit of it. What belongs to
//! the user and not to a project is in the Settings window instead.

mod routing_policy;

use egui::{Context, ScrollArea};
use studio_core::{Project, RoutingPolicy, Spend};

use crate::inspector::Endpoints;
use crate::reach;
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
}

impl ProjectSettings {
    pub(crate) fn new() -> ProjectSettings {
        ProjectSettings {
            window: Summoned::default(),
            page: Page::RoutingPolicy,
            routing_policy: RoutingPolicyPage::default(),
        }
    }

    /// Opens the window, or brings it to the front if it is open.
    pub(crate) fn summon(&mut self) {
        self.window.summon();
    }

    /// Draws the window over `project`, which spent `spend` if that is known.
    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        project: &Project,
        endpoints: &Endpoints,
        spend: Option<Spend>,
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
            ScrollArea::vertical()
                .id_salt(page.title())
                .auto_shrink(false)
                .show(ui, |ui| {
                    match page {
                        Page::RoutingPolicy => {
                            let policy = &project.routing_policy;
                            routing_policy.show(ui, policy, endpoints, spend, &mut out);
                        }
                    }
                    reach::follow(ui);
                });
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
