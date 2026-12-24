//! The Routing Policy page: every rule of the open project for Routing and
//! for what a Run may cost, and what it has spent. The engine takes the whole
//! policy at once, so each edit hands back the policy with that one rule
//! changed.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Id, RichText, Ui};
use studio_core::{Error, Estimate, ProviderId, Reach, RoutingPolicy, RoutingPreset, Spend, Usd};

use super::Outcome;
use crate::compiled::{dollars, estimated};
use crate::drafts::{Drafts, Entry};
use crate::inspector::Endpoints;
use crate::legible::aside;
use crate::words::ended;

/// The page's own state: what the user is in the middle of.
#[derive(Debug, Default)]
pub(super) struct RoutingPolicyPage {
    drafts: Drafts,
    /// The limits the user wants, and has yet to write the amount of. Until
    /// then the project has none.
    unwritten: BTreeSet<Limit>,
}

/// A limit the policy may do without.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Limit {
    PerJob,
    Budget,
}

impl Limit {
    fn name(self) -> &'static str {
        match self {
            Limit::PerJob => "Per-Job cap",
            Limit::Budget => "Budget",
        }
    }
}

/// The policy as it is edited: each change is one edit of its own, on top of
/// the ones before it.
struct Edited<'a> {
    now: RoutingPolicy,
    made: &'a mut Vec<RoutingPolicy>,
}

impl Edited<'_> {
    fn change(&mut self, change: impl FnOnce(&mut RoutingPolicy)) {
        let before = self.now.clone();
        change(&mut self.now);
        if self.now != before {
            self.made.push(self.now.clone());
        }
    }
}

impl RoutingPolicyPage {
    /// Drops what is typed or begun and not yet asked for. Says whether
    /// anything was.
    pub(super) fn forget_typed(&mut self) -> bool {
        let begun = !std::mem::take(&mut self.unwritten).is_empty();
        self.drafts.forget() || begun
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        policy: &RoutingPolicy,
        endpoints: &Endpoints,
        spend: Option<Spend>,
        out: &mut Outcome,
    ) {
        let Outcome { policies, refused } = out;
        let mut edited = Edited {
            now: policy.clone(),
            made: policies,
        };
        aside(
            ui,
            "These rules belong to this project and go where it goes. They count from the next \
             Run: Takes stay as they are. Your Provider Keys are in File > Settings…",
        );

        heading(ui, "What to favour");
        for preset in PRESETS {
            let chosen = policy.preset == preset;
            if choice(ui, chosen, preset_name(preset), favours(preset)) {
                edited.change(|policy| policy.preset = preset);
            }
        }

        heading(ui, "Where Jobs may run");
        for (reach, name, means) in REACHES {
            if choice(ui, policy.reach == reach, name, means) {
                edited.change(|policy| policy.reach = reach);
            }
        }

        heading(ui, "Providers");
        providers(ui, policy, endpoints, &mut edited);

        heading(ui, "Rights");
        let mut commercial = policy.commercial_only;
        if ui
            .checkbox(&mut commercial, "Only for commercial use")
            .changed()
        {
            edited.change(|policy| policy.commercial_only = commercial);
        }
        aside(
            ui,
            "Only Endpoints whose output is known to be free for paid work, by the Model's \
             licence and by its Provider's terms.",
        );

        heading(ui, "Per-Job cap");
        aside(ui, "The most that one Job may be estimated to cost.");
        let cap = self.limit(ui, Limit::PerJob, policy.per_job_cap, refused);
        if let Some(cap) = cap {
            edited.change(|policy| policy.per_job_cap = cap);
        }

        heading(ui, "Budget");
        aside(
            ui,
            "The most that the project may spend in all. A Run that would pass it doesn't start.",
        );
        let budget = self.limit(ui, Limit::Budget, policy.budget, refused);
        if let Some(budget) = budget {
            edited.change(|policy| policy.budget = budget);
        }
        spent(ui, spend, policy.budget);

        heading(ui, "Ask first");
        aside(ui, "A Run whose new cost is above this amount asks first.");
        let threshold = policy.confirm_threshold;
        ui.horizontal(|ui| {
            ui.label("Above $");
            let id = ui.make_persistent_id("ask first");
            let label = "Ask above, in dollars";
            match self.amount(ui, id, label, Some(threshold)) {
                Some(Ok(amount)) => edited.change(|policy| policy.confirm_threshold = amount),
                Some(Err(why)) => *refused = Some(format!("Ask first: {why}")),
                None => {}
            }
        });
        self.drafts.settle(ui);
    }

    /// A limit that may be left out, which is not the same as a limit of
    /// nothing. Returns what the user made of it.
    fn limit(
        &mut self,
        ui: &mut Ui,
        limit: Limit,
        current: Option<Usd>,
        refused: &mut Option<String>,
    ) -> Option<Option<Usd>> {
        if current.is_some() {
            self.unwritten.remove(&limit);
        }
        let limited = current.is_some() || self.unwritten.contains(&limit);
        let name = limit.name();
        let id = ui.make_persistent_id(name);
        let mut made = None;
        let none = ui
            .radio(!limited, "No limit")
            .accessible_name(format!("{name}: no limit"));
        if none.clicked() && limited {
            self.unwritten.remove(&limit);
            made = Some(None);
        }
        ui.horizontal(|ui| {
            let some = ui
                .radio(limited, "At most")
                .accessible_name(format!("{name}: at most"));
            if some.clicked() && !limited {
                self.unwritten.insert(limit);
                ui.memory_mut(|memory| memory.request_focus(id));
            }
            if limited {
                ui.label("$");
                let label = format!("{name}, in dollars");
                match self.amount(ui, id, &label, current) {
                    Some(Ok(amount)) => made = Some(Some(amount)),
                    Some(Err(why)) => *refused = Some(format!("{name}: {why}")),
                    None => {}
                }
            }
        });
        if limited && current.is_none() {
            aside(ui, "There is no limit until you write an amount.");
        } else if current == Some(Usd::ZERO) {
            aside(ui, "$0 allows only what costs nothing.");
        }
        made
    }

    /// A box for an amount of dollars, showing `current`. Returns what was
    /// written once the box lets go, or why that is no amount.
    fn amount(
        &mut self,
        ui: &mut Ui,
        id: Id,
        label: &str,
        current: Option<Usd>,
    ) -> Option<Result<Usd, String>> {
        let shown = current.map_or(String::new(), |usd| usd.to_string());
        let boxed = ui.scope(|ui| {
            ui.set_max_width(120.0);
            self.drafts.text_box(ui, id, label, &shown, Entry::Value)
        });
        boxed.inner.map(|written| parse_amount(&written))
    }
}

/// The amount of dollars the user wrote, with or without its sign, or why it
/// is none, in the engine's words.
fn parse_amount(written: &str) -> Result<Usd, String> {
    let text = written.trim();
    let text = text.strip_prefix('$').unwrap_or(text).trim_start();
    text.parse().map_err(|error| match error {
        Error::InvalidArgument { reason } => ended(&reason),
        error => ended(&error.to_string()),
    })
}

/// Which Providers may be used: every one, or those that are ticked.
fn providers(ui: &mut Ui, policy: &RoutingPolicy, endpoints: &Endpoints, edited: &mut Edited<'_>) {
    // Each Provider, and whether it runs Jobs on this machine.
    let known: BTreeMap<&ProviderId, bool> = endpoints
        .values()
        .flatten()
        .map(|endpoint| (&endpoint.provider, endpoint.local))
        .collect();
    let allowed = policy.allowed_providers.as_ref();
    let every = "Every Provider";
    let later = "Also those that a later version adds.";
    if choice(ui, allowed.is_none(), every, later) {
        edited.change(|policy| policy.allowed_providers = None);
    }
    // Everything known stays allowed, and the user unticks what may not be.
    let only = "What isn't ticked is not used, unless a Node is pinned to it.";
    if choice(ui, allowed.is_some(), "Only these Providers", only) && allowed.is_none() {
        let all = known.keys().map(|&provider| provider.clone()).collect();
        edited.change(|policy| policy.allowed_providers = Some(all));
    }
    let Some(allowed) = allowed else { return };
    ui.indent("providers", |ui| {
        let gone = allowed
            .iter()
            .filter(|&provider| !known.contains_key(provider));
        let rows = (known.iter())
            .map(|(&provider, &local)| (provider, Some(local)))
            .chain(gone.map(|provider| (provider, None)));
        for (provider, local) in rows {
            let place = match local {
                Some(true) => "on this machine",
                Some(false) => "in the cloud",
                None => "not in this version",
            };
            let mut ticked = allowed.contains(provider);
            let text = format!("{}, {place}", provider.0);
            let row = ui
                .checkbox(&mut ticked, text)
                .accessible_name(format!("Allow {}", provider.0));
            if row.changed() {
                edited.change(|policy| {
                    let allowed = policy.allowed_providers.get_or_insert_default();
                    match ticked {
                        true => allowed.insert(provider.clone()),
                        false => allowed.remove(provider),
                    };
                });
            }
        }
        if allowed.is_empty() {
            ui.label("None is ticked, so only a Node with a pin finds an Endpoint.");
        }
    });
}

/// What the project spent: what was billed, apart from what is only
/// estimated, and what that leaves of its `budget`.
fn spent(ui: &mut Ui, spend: Option<Spend>, budget: Option<Usd>) {
    let Some(spend) = spend else {
        aside(ui, "What was spent is not known yet.");
        return;
    };
    ui.label(format!("Billed so far: {}", dollars(spend.actual_usd)));
    ui.label(format!(
        "Estimated on top of that: {}",
        estimated(spend.estimated)
    ));
    aside(
        ui,
        "Estimated are the Jobs under way, and those whose Provider reported no cost.",
    );
    if let Some(budget) = budget {
        ui.label(RichText::new(left(budget, spend.total())).strong());
    }
}

/// How much of `budget` is left once `spent` is gone from it. If that is a
/// minimum, no more than this is left.
fn left(budget: Usd, spent: Estimate) -> String {
    let apart = |more: Usd, less: Usd| {
        dollars(Usd::from_nanos(
            more.as_nanos().saturating_sub(less.as_nanos()),
        ))
    };
    if spent.usd > budget {
        let least = if spent.minimum { "at least " } else { "" };
        return format!("Over the budget by {least}{}", apart(spent.usd, budget));
    }
    let most = if spent.minimum { "at most " } else { "" };
    format!("Left of the budget: {most}{}", apart(budget, spent.usd))
}

const PRESETS: [RoutingPreset; 4] = [
    RoutingPreset::Quality,
    RoutingPreset::Balanced,
    RoutingPreset::Economy,
    RoutingPreset::Local,
];

/// How a preset is called in the app.
pub(crate) fn preset_name(preset: RoutingPreset) -> &'static str {
    match preset {
        RoutingPreset::Quality => "Quality",
        RoutingPreset::Balanced => "Balanced",
        RoutingPreset::Economy => "Economy",
        RoutingPreset::Local => "Local",
    }
}

fn favours(preset: RoutingPreset) -> &'static str {
    match preset {
        RoutingPreset::Quality => {
            "The best Model, whatever it costs. Cost and speed decide between near equals."
        }
        RoutingPreset::Balanced => "A good Model for the money.",
        RoutingPreset::Economy => "The cheapest. Quality and speed decide between similar prices.",
        RoutingPreset::Local => {
            "Whatever runs on this machine before all that doesn't, then as Balanced."
        }
    }
}

const REACHES: [(Reach, &str, &str); 3] = [
    (
        Reach::Any,
        "Anywhere",
        "On this machine and at cloud Providers.",
    ),
    (
        Reach::LocalOnly,
        "Local only",
        "On this machine. A Node pinned to a cloud Endpoint still goes there.",
    ),
    (
        Reach::Offline,
        "Offline",
        "On this machine and without a connection. No pin gets past it.",
    ),
];

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).strong());
}

/// One of several choices, with what it means under it. Says whether it was
/// picked.
fn choice(ui: &mut Ui, chosen: bool, name: &str, means: &str) -> bool {
    let picked = ui.radio(chosen, name).clicked();
    ui.indent(name, |ui| aside(ui, means));
    picked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legible::tests::assert_legible_everywhere;

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    #[test]
    fn an_amount_is_read_exactly_with_or_without_its_sign() {
        assert_eq!(parse_amount(" $0.05 "), Ok(usd("0.05")));
        assert_eq!(parse_amount("$ 12"), Ok(usd("12")));
        assert_eq!(parse_amount("0"), Ok(Usd::ZERO));
        for written in ["", "$", "-1", "1,50", "ten", "0.1234567891"] {
            let refused = parse_amount(written);
            assert!(
                refused.as_ref().is_err_and(|why| why.contains("0.05")),
                "{written:?}: {refused:?}"
            );
        }
    }

    #[test]
    fn what_is_left_says_when_it_is_only_a_bound() {
        let spent = |amount, minimum| Estimate {
            usd: usd(amount),
            minimum,
        };
        let left = |amount, minimum| left(usd("5"), spent(amount, minimum));

        assert_eq!(left("1.25", false), "Left of the budget: $3.75");
        assert_eq!(left("1.25", true), "Left of the budget: at most $3.75");
        assert_eq!(left("5", false), "Left of the budget: $0.00");
        assert_eq!(left("7", false), "Over the budget by $2.00");
        assert_eq!(left("7", true), "Over the budget by at least $2.00");
    }

    #[test]
    fn each_change_is_an_edit_of_its_own_and_none_is_no_edit() {
        let mut made = Vec::new();
        let mut edited = Edited {
            now: RoutingPolicy::default(),
            made: &mut made,
        };

        edited.change(|policy| policy.budget = Some(usd("5")));
        edited.change(|policy| policy.budget = Some(usd("5")));
        edited.change(|policy| policy.commercial_only = true);

        assert_eq!(made.len(), 2);
        assert!(!made[0].commercial_only);
        assert_eq!(made[1].budget, Some(usd("5")), "it follows the first");
    }

    #[test]
    fn every_text_is_legible() {
        let policy = RoutingPolicy {
            budget: Some(Usd::ZERO),
            allowed_providers: Some([ProviderId("gone".to_owned())].into()),
            ..RoutingPolicy::default()
        };
        let mut page = RoutingPolicyPage::default();
        page.unwritten.insert(Limit::PerJob);

        for spend in [None, Some(Spend::default())] {
            assert_legible_everywhere(|ui| {
                let mut out = Outcome::default();
                page.show(ui, &policy, &Endpoints::new(), spend, &mut out);
            });
        }
    }
}
