//! The confirmation: one dialog that asks for everything a Run needs its user
//! to agree to, after the engine refused to start it without. Cloning a Voice
//! asks for the same things, and deleting a clone for a yes.
//!
//! What it shows is what is agreed to. Each need has a tick of its own, but
//! for the cost, whose consent is the button that names it. The acceptance is
//! the engine's own list, and its maximum the very amount on the button, so what
//! has come to cost or need more is refused again and asked about again.
//!
//! Nothing here may be agreed to by accident. The dialog comes up while the
//! user is still pressing Run, so it takes no answer until it has been there
//! for [`READING`], no key that is held down ever answers it, and the
//! keyboard starts on the button that starts nothing.

use egui::{
    Align, Button, Checkbox, Context, Event, Id, Key, Modal, Modifiers, Response, RichText,
    ScrollArea, Ui,
};
use studio_core::api::{Command, NodeOutcome, Reply, RunOutcome};
use studio_core::{
    EndpointId, Error, Estimate, Licence, NodeGraph, NodeId, Owner, Project, ProjectId, ProviderId,
    ProviderVoice, RunAcceptance, RunNeed, Spend, Usd, VoiceId, WhyMissed, size_in_words as size,
};

use crate::legible;
use crate::node_graph::type_title;
use crate::reach;
use crate::runs::{NodeState, Phase, Tracked};
use crate::weights::{allowed, files, hosts, licences, link, terms};
use crate::words::{ended, full_name};

/// For how many seconds what is asked is there before it can be answered. The
/// second click of a double click comes sooner.
const READING: f64 = 0.5;

/// What waits for its user.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Waiting {
    /// A Run of `targets` of `owner`, or of all of it.
    Run {
        owner: Owner,
        targets: Option<Vec<NodeId>>,
    },
    /// `provider` is to clone `voice`, and would be sent what `sent` names.
    Clone {
        voice: VoiceId,
        provider: ProviderId,
        sent: String,
    },
    /// A clone is to be deleted from the user's account.
    RemoveClone(ProviderVoice),
}

impl Waiting {
    /// What the button says that does nothing of it.
    fn no(&self) -> &'static str {
        match self {
            Waiting::Run { .. } => "Don't run",
            Waiting::Clone { .. } => "Don't clone",
            Waiting::RemoveClone(_) => "Keep it",
        }
    }

    /// What is done once the user has agreed.
    fn under_way(&self) -> &'static str {
        match self {
            Waiting::Run { .. } => "Starting the Run.",
            Waiting::Clone { .. } => "Starting to clone.",
            Waiting::RemoveClone(_) => "Asking the Provider to delete it.",
        }
    }

    /// The API command that asks for it in `project`, with what the user
    /// agreed to.
    pub(crate) fn command(&self, project: ProjectId, acceptance: Option<RunAcceptance>) -> Command {
        match self.clone() {
            Waiting::Run { owner, targets } => Command::Run {
                project,
                owner,
                targets,
                acceptance,
            },
            Waiting::Clone {
                voice, provider, ..
            } => Command::CloneVoice {
                project,
                voice,
                provider: Some(provider),
                acceptance,
            },
            Waiting::RemoveClone(clone) => Command::RemoveClone {
                project,
                clone,
                acceptance,
            },
        }
    }
}

/// Something that waits for its user.
#[derive(Debug)]
pub(crate) struct Confirmation {
    pub(crate) waiting: Waiting,
    /// What it would newly cost.
    cost: Estimate,
    needs: Vec<RunNeed>,
    /// Those of `needs` that are ticked.
    agreed: Vec<RunNeed>,
    /// What the user agreed to before, for which it was refused again.
    before: Option<Before>,
    /// Where Jobs could go that failed in the last Run.
    stand_ins: Option<StandIns>,
    money: Money,
    /// When it was first drawn as it is now.
    shown: Option<f64>,
    /// It is on its way with what was agreed to.
    sent: bool,
}

#[derive(Debug)]
struct Before {
    cost: Estimate,
    needs: Vec<RunNeed>,
}

/// What the project has spent.
#[derive(Debug, Clone, Copy)]
enum Money {
    /// The answer is on its way.
    Asked,
    /// The engine couldn't say.
    Unknown,
    Known {
        spent: Spend,
        budget: Option<Usd>,
    },
}

/// The Endpoints that could take over Jobs which failed in the last Run, if
/// the user agreed to what that takes. The engine doesn't ask for it when the
/// Run starts, as it hopes to do without them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StandIns {
    /// The most the Run would newly cost with them.
    cost: Estimate,
    needs: Vec<RunNeed>,
    /// Which Endpoint could take over for which Node.
    of: Vec<(NodeId, EndpointId)>,
}

/// What the user decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Not to run.
    Decline,
    /// To run with what they agreed to.
    Accept(RunAcceptance),
    /// To run, and to leave it at the Endpoint that failed.
    WithoutStandIns,
}

impl Confirmation {
    /// What to ask about `waiting`, which the engine refused as it would newly
    /// cost `cost` and needs `needs`.
    pub(crate) fn new(waiting: Waiting, cost: Estimate, needs: Vec<RunNeed>) -> Confirmation {
        Confirmation {
            waiting,
            cost,
            needs,
            agreed: Vec::new(),
            before: None,
            stand_ins: None,
            money: Money::Asked,
            shown: None,
            sent: false,
        }
    }

    /// What to ask so that `stand_ins` can take over this time.
    pub(crate) fn for_stand_ins(
        owner: Owner,
        targets: Option<Vec<NodeId>>,
        stand_ins: StandIns,
    ) -> Confirmation {
        let (waiting, needs) = (Waiting::Run { owner, targets }, stand_ins.needs.clone());
        Confirmation {
            stand_ins: Some(stand_ins.clone()),
            ..Confirmation::new(waiting, stand_ins.cost, needs)
        }
    }

    /// It was refused again: it would newly cost `cost` by now, and needs
    /// `needs`.
    pub(crate) fn refused_again(&mut self, cost: Estimate, needs: Vec<RunNeed>) {
        let (cost, needs) = match &self.stand_ins {
            Some(stand_ins) => stand_ins.beside(cost, needs),
            None => (cost, needs),
        };
        self.before = Some(Before {
            cost: std::mem::replace(&mut self.cost, cost),
            needs: std::mem::replace(&mut self.needs, needs),
        });
        self.agreed.retain(|agreed| self.needs.contains(agreed));
        self.money = Money::Asked;
        self.shown = None;
        self.sent = false;
    }

    /// Takes in what the project has spent.
    pub(crate) fn told_spend(&mut self, answer: &Result<Reply, Error>) {
        self.money = match *answer {
            Ok(Reply::Jobs { spend, budget, .. }) => Money::Known {
                spent: spend,
                budget,
            },
            _ => Money::Unknown,
        };
    }

    /// The needs that are agreed to as items, which is all but the cost.
    fn items(&self) -> impl Iterator<Item = &RunNeed> {
        let needs = self.needs.iter();
        needs.filter(|need| !matches!(need, RunNeed::Cost { .. }))
    }

    fn is_all_agreed(&self) -> bool {
        self.items().all(|need| self.agreed.contains(need))
    }

    /// What the user agrees to with the main button: the amount it names, and
    /// everything that is ticked.
    fn acceptance(&self) -> RunAcceptance {
        RunAcceptance {
            max_cost_usd: Some(self.cost.usd),
            items: self.items().cloned().collect(),
        }
    }

    /// Whether `need` was not there when the user agreed before.
    fn is_new(&self, need: &RunNeed) -> bool {
        (self.before.as_ref()).is_some_and(|before| !before.needs.contains(need))
    }

    /// Whether it may cost anything, for which the budget is to be looked up.
    pub(crate) fn may_cost(&self) -> bool {
        !matches!(self.waiting, Waiting::RemoveClone(_))
    }

    /// Draws the dialog over everything else, for something of `project`.
    /// `escaped` is whether the user pressed Escape.
    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        project: &Project,
        escaped: bool,
    ) -> Option<Answer> {
        // Once it is sent the user has agreed, and the engine answers at once.
        if escaped && !self.sent {
            return Some(Answer::Decline);
        }
        let now = ctx.input(|input| input.time);
        let left = READING - (now - *self.shown.get_or_insert(now));
        let open = left <= 0.0 && !self.sent;
        if left > 0.0 {
            ctx.request_repaint_after_secs(left as f32);
        }
        let graph = match &self.waiting {
            Waiting::Run { owner, .. } => project.owned(*owner).ok().map(|owned| owned.graph),
            Waiting::Clone { .. } | Waiting::RemoveClone(_) => None,
        };
        let named = |node| node_name(graph, node);

        let modal = Modal::new(Id::unique("run confirmation"));
        let answer = modal.show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(self.title(project, &named));
            ui.label(match &self.waiting {
                Waiting::Run { .. } => {
                    "It needs your agreement. Until then nothing runs and nothing is spent."
                }
                Waiting::Clone { .. } => {
                    "It needs your agreement. Until then nothing is sent and nothing is spent."
                }
                Waiting::RemoveClone(_) => "It can't be undone, so it needs your agreement.",
            });
            if let Some(changed) = self.changed() {
                ui.colored_label(legible::warning(ui.visuals()), changed);
            }
            ui.separator();
            // These stay in sight, however long the list is.
            if self.may_cost() {
                self.costs(ui);
            }
            if let Waiting::Clone { sent, .. } = &self.waiting {
                ui.label(format!("Sent: {}", ended(sent)));
            }
            self.reasons(ui, &named);
            let items: Vec<RunNeed> = self.items().cloned().collect();
            let first_new = items.iter().find(|need| self.is_new(need));
            let first_new = first_new.filter(|_| self.is_fresh(ui));
            let room = ctx.content_rect().height() - 340.0;
            ScrollArea::vertical()
                .max_height(room.max(120.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut drawn_at = Vec::new();
                    for need in &items {
                        ui.add_space(8.0);
                        let drawn = self.item(ui, open, need, &named);
                        if first_new == Some(need) {
                            drawn.scroll_to_me(Some(Align::TOP));
                        }
                        drawn_at.push(drawn.rect);
                    }
                    // With all that is said of it, if there is room for that.
                    if let Some(widget) = reach::reached(ui) {
                        let room = ui.clip_rect().height();
                        let mut whole = drawn_at.iter().filter(|item| item.height() <= room);
                        let item = whole.find(|item| item.contains_rect(widget));
                        ui.scroll_to_rect(*item.unwrap_or(&widget), None);
                    }
                });
            ui.separator();
            self.buttons(ui, open)
        });
        answer.inner
    }

    /// What is asked, in a line.
    fn title(&self, project: &Project, named: &dyn Fn(NodeId) -> String) -> String {
        match &self.waiting {
            Waiting::Run { owner, targets } => {
                let title = full_name(project, *owner).unwrap_or_else(|| owner.to_string());
                match targets {
                    None => format!("Run {title}?"),
                    Some(targets) => {
                        let names: Vec<_> = targets.iter().map(|&node| named(node)).collect();
                        format!("Run {} of {title}?", names.join(" and "))
                    }
                }
            }
            Waiting::Clone {
                voice, provider, ..
            } => {
                let voice = project.voice(*voice).map_or("a Voice", |voice| &voice.name);
                format!("Clone “{voice}” at {}?", provider.0)
            }
            Waiting::RemoveClone(clone) => {
                format!(
                    "Delete a clone from your account with {}?",
                    clone.provider.0
                )
            }
        }
    }

    /// What is different since the user agreed, if they did.
    fn changed(&self) -> Option<String> {
        let before = self.before.as_ref()?;
        let mut changes = Vec::new();
        if before.cost != self.cost {
            let (now, then) = (words(self.cost), words(before.cost));
            changes.push(format!("the new cost is {now}, and was {then}"));
        }
        match self.items().filter(|need| self.is_new(need)).count() {
            0 => {}
            1 => changes.push("it needs one thing more, marked New".to_owned()),
            more => changes.push(format!("it needs {more} things more, marked New")),
        }
        if changes.is_empty() {
            changes.push("it needs something else than before".to_owned());
        }
        Some(format!(
            "Not started, as this changed since you agreed: {}.",
            changes.join("; ")
        ))
    }

    /// What the Run costs, and what that leaves of the budget.
    fn costs(&self, ui: &mut Ui) {
        let up_to = match &self.stand_ins {
            Some(_) if !is_unknown(self.cost) && !self.cost.minimum => "up to ",
            _ => "",
        };
        let cost = format!("New cost: {up_to}{}", words(self.cost));
        ui.label(RichText::new(cost).strong());
        let limit = self.needs.iter().find_map(|need| match need {
            RunNeed::Cost { above } => Some(*above),
            _ => None,
        });
        if let Some(limit) = limit {
            let agreed = self.before.as_ref().map(|before| before.cost.usd);
            ui.label(if agreed == Some(limit) {
                format!("That is more than the ${limit} you agreed to.")
            } else {
                format!("That is above ${limit}, from where this project asks first.")
            });
        }
        match self.money {
            Money::Asked => ui.label("Looking up what is left of the budget."),
            Money::Unknown => ui.label("What is left of the budget could not be looked up."),
            Money::Known { spent, budget } => ui.label(remaining(spent, budget)),
        };
    }

    /// Why the Run asks although it could start.
    fn reasons(&self, ui: &mut Ui, named: &dyn Fn(NodeId) -> String) {
        for (node, endpoint) in self.stand_ins.iter().flat_map(|stand_ins| &stand_ins.of) {
            ui.label(format!(
                "{} failed in the last Run. If that happens again, {endpoint} can take over, but \
                 only with your agreement.",
                named(*node)
            ));
        }
    }

    /// One need, with its tick and what the user should know before that.
    fn item(
        &mut self,
        ui: &mut Ui,
        open: bool,
        need: &RunNeed,
        named: &dyn Fn(NodeId) -> String,
    ) -> Response {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            if self.is_new(need) {
                ui.label(RichText::new("New").strong());
            }
            let mut agreed = self.agreed.contains(need);
            let tick = Checkbox::new(&mut agreed, question(need, named));
            if ui.add_enabled(open, tick).changed() {
                if agreed {
                    self.agreed.push(need.clone());
                } else {
                    self.agreed.retain(|other| other != need);
                }
            }
            match need {
                RunNeed::Cost { .. } => {}
                RunNeed::OpenCost { .. } => {
                    ui.label(
                        "It goes by the length or size of something that isn't made yet, so \
                         nobody can say now what it comes to.",
                    );
                }
                RunNeed::PriceInDoubt {
                    provider,
                    known,
                    listed,
                    ..
                } => {
                    ui.label(format!(
                        "{} lists a far higher price than this app knows, which may be a \
                         mistake. By that its Job would cost ${listed}, not ${known}. The new \
                         cost above goes by what this app knows.",
                        provider.0
                    ));
                }
                // Every field by name, so that a new one can't go unsaid.
                RunNeed::MediaConsent { endpoint: _, terms } => media(ui, terms.as_deref()),
                RunNeed::VoiceConsent { recordings, .. } => {
                    let of = match recordings.len() {
                        1 => "a recording",
                        _ => "recordings",
                    };
                    let why = match &self.waiting {
                        Waiting::Clone { .. } => "make a voice of its own that sounds like",
                        Waiting::Run { .. } | Waiting::RemoveClone(_) => "speak as",
                    };
                    ui.label(format!(
                        "An Endpoint would get {of} of this Voice, to {why} whoever is heard \
                         there. You need that person's leave, unless it is you. You are not \
                         asked again for the same recording, in any project."
                    ));
                }
                RunNeed::Download { manifest, .. } => {
                    ui.label(format!(
                        "From {}. The files stay on this disk, for all your projects, until you \
                         delete them in File > Settings… under Models.",
                        hosts(manifest)
                    ));
                    terms(ui, manifest);
                    files(ui, manifest);
                }
                RunNeed::AcceptLicence { licence, .. } => self.licence(ui, licence),
                RunNeed::RepeatUnknownJob { job, .. } => {
                    ui.label(format!(
                        "It is not known what became of its Job {job}. If its Provider did it, \
                         you pay for that one and for another."
                    ));
                }
                RunNeed::RemoveClone { .. } => {
                    ui.label(
                        "Undo doesn't bring it back, and every Voice that speaks in it needs \
                         another.",
                    );
                }
            }
        })
        .response
    }

    /// What `licence` allows, as far as the weights that come under it are
    /// among what is asked, and where to read it.
    fn licence(&self, ui: &mut Ui, licence: &Licence) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Read it first:");
            link(ui, &licence.url, &licence.url);
        });
        let manifests = self.needs.iter().filter_map(|need| match need {
            RunNeed::Download { manifest, .. } => Some(manifest),
            _ => None,
        });
        let mut said = Vec::new();
        let of_licence = manifests.flat_map(licences);
        for (_, rights) in of_licence.filter(|(theirs, _)| *theirs == licence) {
            if !said.contains(&rights) {
                said.push(rights);
                ui.label(allowed(rights));
            }
        }
    }

    fn buttons(&mut self, ui: &mut Ui, open: bool) -> Option<Answer> {
        let mut answer = None;
        let known = !self.may_cost() || !matches!(self.money, Money::Asked);
        let agreed = self.is_all_agreed();
        ui.horizontal(|ui| {
            let refuse = ui.add_enabled(!self.sent, Button::new(self.waiting.no()));
            // The keyboard starts here, and comes back here if it is nowhere.
            let nowhere = ui.memory(|memory| memory.focused()).is_none();
            if !self.sent && (nowhere || self.is_fresh(ui)) {
                refuse.request_focus();
            }
            if refuse.clicked() && open {
                // For whatever had the keyboard before.
                refuse.surrender_focus();
                answer = Some(Answer::Decline);
            }
            if self.stand_ins.is_some() {
                let without = Button::new("Run without that");
                if ui.add_enabled(open, without).clicked() {
                    answer = Some(Answer::WithoutStandIns);
                }
            }
            let run = Button::new(self.main_button());
            if ui.add_enabled(open && known && agreed, run).clicked() {
                self.sent = true;
                answer = Some(Answer::Accept(self.acceptance()));
            }
            if self.sent {
                ui.spinner();
                ui.label(self.waiting.under_way());
            } else if !agreed {
                ui.label("Tick everything you are asked to go on.");
            }
        });
        answer
    }

    /// Whether this is the first frame that shows what is asked now.
    fn is_fresh(&self, ui: &Ui) -> bool {
        self.shown == Some(ui.input(|input| input.time))
    }

    fn main_button(&self) -> String {
        let cost = self.cost;
        let verb = match self.waiting {
            Waiting::Run { .. } => "Run",
            Waiting::Clone { .. } => "Clone",
            Waiting::RemoveClone(_) => return "Delete it for good".to_owned(),
        };
        if is_unknown(cost) {
            format!("{verb} at an unknown cost")
        } else if self.stand_ins.is_some() && !cost.minimum {
            format!("{verb} for up to {}", words(cost))
        } else {
            format!("{verb} for {}", words(cost))
        }
    }
}

impl StandIns {
    /// Those that could take over in another Run of `targets` in `graph`, or
    /// of all of it, going by how the `last` Run of it ended. Without them it
    /// would newly cost `cost`, if that is known.
    pub(crate) fn after(
        last: &Tracked,
        graph: &NodeGraph,
        targets: Option<&[NodeId]>,
        cost: Option<Estimate>,
    ) -> Option<StandIns> {
        let Phase::Over(RunOutcome::Failed { .. }) = last.phase() else {
            return None;
        };
        let mut found = StandIns {
            cost: cost.unwrap_or_default(),
            needs: Vec::new(),
            of: Vec::new(),
        };
        let mut costs = Vec::new();
        for node in (graph.nodes.iter()).filter(|node| runs(graph, targets, node.id)) {
            let Some(NodeState::Done(NodeOutcome::Failed { missed, .. })) = last.node(node.id)
            else {
                continue;
            };
            // The best of them alone. If that fails too, the next is asked for.
            let best = missed.iter().find_map(|missed| match &missed.why {
                WhyMissed::NeedsAcceptance { new_cost, needs } => Some((missed, new_cost, needs)),
                _ => None,
            });
            let Some((missed, &new_cost, needs)) = best else {
                continue;
            };
            costs.push((new_cost, missed.cost.unwrap_or_default()));
            found.of.push((node.id, missed.endpoint.clone()));
            add_needs(&mut found.needs, needs);
        }
        // Each `new_cost` counts what all of the Run cost by then and that
        // Endpoint, but none of the other Endpoints that would take over.
        for (index, &(new_cost, _)) in costs.iter().enumerate() {
            let others = costs.iter().enumerate();
            let others = others.filter(|(other, _)| *other != index);
            let with_others = new_cost + others.map(|(_, (_, own))| *own).sum::<Estimate>();
            found.cost = dearer(found.cost, with_others);
        }
        (!found.of.is_empty()).then_some(found)
    }

    /// What to ask for if the Run itself newly costs `cost` and needs `needs`.
    fn beside(&self, cost: Estimate, mut needs: Vec<RunNeed>) -> (Estimate, Vec<RunNeed>) {
        add_needs(&mut needs, &self.needs);
        (dearer(self.cost, cost), needs)
    }
}

/// Keeps the keyboard to the dialog, and says whether the user pressed Escape.
/// It comes before anything else looks at the keys, as those of the workspace
/// would change what is behind the dialog.
pub(crate) fn take_keys(ctx: &Context) -> bool {
    ctx.input_mut(|input| {
        let escaped = input.consume_key(Modifiers::NONE, Key::Escape);
        input.events.retain(|event| match event {
            // A key held down since before the dialog came up answers nothing.
            Event::Key {
                key: Key::Enter | Key::Space,
                repeat,
                ..
            } => !repeat,
            Event::Key { key, .. } => *key == Key::Tab,
            _ => true,
        });
        escaped
    })
}

/// Gives the keyboard back to `from`, which had it when the Run was asked for,
/// unless the user went elsewhere. The key that declined has to be let go
/// first, or held down it would ask for the Run again.
pub(crate) fn give_back(ctx: &Context, from: &mut Option<Id>) {
    let held = |key| ctx.input(|input| input.key_down(key));
    if from.is_none() || held(Key::Enter) || held(Key::Space) {
        return;
    }
    if let Some(from) = from.take()
        && ctx.memory(|memory| memory.focused()).is_none()
    {
        ctx.memory_mut(|memory| memory.request_focus(from));
    }
}

/// What the user says yes to with a tick.
fn question(need: &RunNeed, named: &dyn Fn(NodeId) -> String) -> String {
    match need {
        // The main button asks for it.
        RunNeed::Cost { above } => format!("Pay more than ${above}"),
        RunNeed::OpenCost { node } | RunNeed::PriceInDoubt { node, .. } => {
            format!("Pay whatever {} comes to", named(*node))
        }
        RunNeed::MediaConsent { endpoint, .. } => format!("Send my media to {endpoint}"),
        RunNeed::VoiceConsent { name, .. } => format!("I may use the voice of {name}"),
        RunNeed::Download { manifest, size: of } => {
            format!("Download {} for {}", size(*of), manifest.endpoint)
        }
        RunNeed::AcceptLicence { endpoint, licence } => {
            format!("Accept the licence {} of {endpoint}", licence.name)
        }
        RunNeed::RepeatUnknownJob { node, .. } => {
            format!("Run {} again, which may cost twice", named(*node))
        }
        RunNeed::RemoveClone { clone, name } => {
            format!(
                "Delete the clone {name} from my account with {}",
                clone.provider.0
            )
        }
    }
}

/// What sending media to an Endpoint means. `terms` is what becomes of it
/// there.
fn media(ui: &mut Ui, terms: Option<&str>) {
    ui.label(
        "It would get pictures, video or sound that you imported, or that was made from those, \
         for the first time. You are not asked again for this Endpoint, in any project.",
    );
    ui.label(terms.map_or_else(
        || "What its Provider keeps of them is not known here. Its own terms say.".to_owned(),
        |terms| format!("What becomes of them there: {}", ended(terms)),
    ));
}

/// What `spent` leaves of `budget`.
fn remaining(spent: Spend, budget: Option<Usd>) -> String {
    let total = spent.total();
    let Some(budget) = budget else {
        return format!("This project has no budget. Spent so far: {total}.");
    };
    let left = budget.as_nanos().saturating_sub(total.usd.as_nanos());
    let at_most = if total.minimum { "at most " } else { "" };
    format!(
        "Left of the project's budget: {at_most}${} of ${budget}.",
        Usd::from_nanos(left)
    )
}

/// Whether nothing at all is known of what `cost` comes to.
fn is_unknown(cost: Estimate) -> bool {
    cost.minimum && cost.usd == Usd::ZERO
}

/// `cost` to the last decimal, as it is what is agreed to, and never as
/// nothing if it isn't known.
pub(crate) fn words(cost: Estimate) -> String {
    if is_unknown(cost) {
        "not known".to_owned()
    } else {
        cost.to_string()
    }
}

/// Adds to `needs` those of `more` it lacks. Of the cost one is enough.
fn add_needs(needs: &mut Vec<RunNeed>, more: &[RunNeed]) {
    let is_cost = |need: &RunNeed| matches!(need, RunNeed::Cost { .. });
    for need in more {
        let there = |other: &RunNeed| other == need || (is_cost(other) && is_cost(need));
        if !needs.iter().any(there) {
            needs.push(need.clone());
        }
    }
}

/// An estimate that covers both.
fn dearer(one: Estimate, other: Estimate) -> Estimate {
    Estimate {
        usd: one.usd.max(other.usd),
        minimum: one.minimum || other.minimum,
    }
}

/// A Node of `graph` as the Node Graph panel calls it, or what is done without
/// one.
fn node_name(graph: Option<&NodeGraph>, node: NodeId) -> String {
    if node == NodeId::NONE {
        return "the cloning".to_owned();
    }
    let found = graph.and_then(|graph| graph.node(node));
    found.map_or_else(
        || format!("Node {node}"),
        |found| format!("“{} #{node}”", type_title(&found.node_type)),
    )
}

/// Whether a Run of `targets` in `graph`, or of all of it, runs `node`: it is
/// one of them or feeds one.
fn runs(graph: &NodeGraph, targets: Option<&[NodeId]>, node: NodeId) -> bool {
    let Some(targets) = targets else { return true };
    let mut reached = targets.to_vec();
    let mut next = 0;
    while let Some(&at) = reached.get(next) {
        if at == node {
            return true;
        }
        next += 1;
        for feeds in graph.connections.iter().filter(|c| c.to.node == at) {
            if !reached.contains(&feeds.from.node) {
                reached.push(feeds.from.node);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use studio_core::api::Event as ApiEvent;
    use studio_core::{
        BlobHash, Connection, EditRate, Format, JobRecordId, MissedFallback, ModelId, Node,
        NodeEditor, NodeTypeId, PortRef, ProjectId, ProviderId, RunId, ShotId, VoiceId,
        VoiceRecording, WeightManifest,
    };

    use super::*;
    use crate::legible::tests::assert_legible;
    use crate::runs::Runs;
    use crate::weights::tests::file;

    const SHOT: Owner = Owner::Shot(ShotId(1));

    fn usd(written: &str) -> Usd {
        written.parse().unwrap()
    }

    fn exactly(written: &str) -> Estimate {
        Estimate::exactly(usd(written))
    }

    fn at_least(written: &str) -> Estimate {
        Estimate {
            usd: usd(written),
            minimum: true,
        }
    }

    fn above(written: &str) -> RunNeed {
        let above = usd(written);
        RunNeed::Cost { above }
    }

    fn repeat(job: u64) -> RunNeed {
        RunNeed::RepeatUnknownJob {
            node: NodeId(1),
            job: JobRecordId(job),
        }
    }

    fn asked(cost: Estimate, needs: &[RunNeed]) -> Confirmation {
        let (owner, targets) = (SHOT, None);
        Confirmation::new(Waiting::Run { owner, targets }, cost, needs.to_vec())
    }

    #[test]
    fn exactly_what_is_shown_is_accepted() {
        let open = RunNeed::OpenCost { node: NodeId(2) };
        let needs = [above("0.10"), open.clone(), repeat(3)];
        let mut confirmation = asked(exactly("0.123456789"), &needs);
        assert_eq!(confirmation.main_button(), "Run for $0.123456789");
        assert!(!confirmation.is_all_agreed());
        confirmation.agreed = vec![repeat(3), open.clone()];
        assert!(confirmation.is_all_agreed(), "the button is for the cost");
        let acceptance = RunAcceptance {
            max_cost_usd: Some(usd("0.123456789")),
            items: vec![open, repeat(3)],
        };
        assert_eq!(confirmation.acceptance(), acceptance);
    }

    #[test]
    fn a_minimum_says_so_and_nothing_known_is_not_nothing() {
        let button = |cost| asked(cost, &[]).main_button();
        assert_eq!(button(exactly("0")), "Run for $0.00");
        assert_eq!(button(at_least("0.3")), "Run for at least $0.30");
        assert_eq!(button(at_least("0")), "Run at an unknown cost");
        assert_eq!(words(at_least("0")), "not known");
    }

    #[test]
    fn a_job_that_was_not_agreed_to_is_not_covered_by_an_older_one() {
        let mut confirmation = asked(exactly("0.01"), &[repeat(1)]);
        assert_eq!(confirmation.changed(), None);
        confirmation.agreed = vec![repeat(1)];

        confirmation.refused_again(exactly("0.01"), vec![repeat(1), repeat(2)]);

        assert_eq!(confirmation.agreed, [repeat(1)]);
        assert!(!confirmation.is_all_agreed());
        let changed = confirmation.changed().unwrap();
        assert!(changed.contains("one thing more"), "{changed}");
        assert!(!changed.contains("cost"), "{changed}");
        assert!(confirmation.is_new(&repeat(2)) && !confirmation.is_new(&repeat(1)));
    }

    #[test]
    fn what_is_left_of_the_budget() {
        let spent = |actual_usd, estimated| Spend {
            actual_usd: usd(actual_usd),
            estimated,
        };
        let five = Some(usd("5"));
        for (spent, budget, said) in [
            (
                spent("1", exactly("0.25")),
                five,
                "Left of the project's budget: $3.75 of $5.00.",
            ),
            (
                spent("1", at_least("0.25")),
                five,
                "Left of the project's budget: at most $3.75 of $5.00.",
            ),
            (
                spent("7", exactly("0")),
                five,
                "Left of the project's budget: $0.00 of $5.00.",
            ),
            (
                spent("1", at_least("0.25")),
                None,
                "This project has no budget. Spent so far: at least $1.25.",
            ),
        ] {
            assert_eq!(remaining(spent, budget), said);
        }
    }

    /// Nodes 1 to 4, of which 1 feeds 2, and 3 feeds 4.
    fn graph() -> NodeGraph {
        let mut graph = NodeGraph::default();
        graph.nodes = [1, 2, 3, 4]
            .map(|id| Node {
                id: NodeId(id),
                node_type: NodeTypeId::new("text_to_video"),
                params: Default::default(),
                output: false,
                pin: None,
                allow_other_models: false,
                seed: 0,
                editor: NodeEditor::default(),
            })
            .into();
        graph.connections = [(1, 2), (3, 4)]
            .map(|(from, to)| Connection {
                from: PortRef::new(NodeId(from), "video"),
                to: PortRef::new(NodeId(to), "video"),
            })
            .into();
        graph
    }

    /// A stand-in that costs `cost`, for which the Run would cost `new_cost`.
    fn missed(endpoint: &str, cost: &str, new_cost: &str, needs: &[RunNeed]) -> MissedFallback {
        MissedFallback {
            endpoint: EndpointId(endpoint.to_owned()),
            cost: Some(exactly(cost)),
            why: WhyMissed::NeedsAcceptance {
                new_cost: exactly(new_cost),
                needs: needs.to_vec(),
            },
        }
    }

    /// The Runs of a project whose last one failed at the Nodes `failed`.
    fn after_failing_at(failed: &[(u64, Vec<MissedFallback>)]) -> Runs {
        let (project, run) = (ProjectId(1), RunId(1));
        let mut runs = Runs::default();
        runs.apply(&ApiEvent::RunStarted {
            project,
            run,
            owner: SHOT,
            est_cost_usd: 0.0,
        });
        for (node, missed) in failed {
            runs.apply(&ApiEvent::NodeFinished {
                project,
                run,
                node: NodeId(*node),
                outcome: NodeOutcome::Failed {
                    reason: "it is down".to_owned(),
                    failure: None,
                    tried: Vec::new(),
                    missed: missed.clone(),
                },
            });
        }
        runs.apply(&ApiEvent::RunFinished {
            project,
            run,
            outcome: RunOutcome::Failed {
                reason: "it is down".to_owned(),
                failure: None,
            },
            take: None,
        });
        runs
    }

    #[test]
    fn only_the_best_stand_in_of_a_node_that_runs_is_asked_for() {
        let consent = |endpoint: &str| RunNeed::MediaConsent {
            endpoint: EndpointId(endpoint.to_owned()),
            terms: None,
        };
        let other_model = MissedFallback {
            endpoint: EndpointId("other".to_owned()),
            cost: None,
            why: WhyMissed::OtherModel {
                model: ModelId("other".to_owned()),
            },
        };
        let runs = after_failing_at(&[
            (
                1,
                vec![
                    other_model.clone(),
                    missed("a", "0.10", "0.30", &[consent("a")]),
                    missed("b", "0.20", "0.40", &[consent("b")]),
                ],
            ),
            (
                4,
                vec![missed("c", "0.05", "0.25", &[above("0.20"), consent("c")])],
            ),
        ]);
        let last = runs.of(SHOT).unwrap();
        let after =
            |targets: Option<&[NodeId]>, cost| StandIns::after(last, &graph(), targets, cost);
        let of = |node, endpoint: &str| (NodeId(node), EndpointId(endpoint.to_owned()));

        let both = after(None, None).unwrap();
        assert_eq!(both.of, [of(1, "a"), of(4, "c")]);
        assert_eq!(both.needs, [consent("a"), above("0.20"), consent("c")]);
        assert_eq!(both.cost, exactly("0.35"), "with both of them");
        // The Endpoint that failed may be the dearer one.
        let dear = after(None, Some(exactly("0.50"))).unwrap();
        assert_eq!(dear.cost, exactly("0.50"));

        let one = after(Some(&[NodeId(2)]), None).unwrap();
        assert_eq!(one.of, [of(1, "a")], "which feeds the target");
        assert_eq!(one.cost, exactly("0.30"));
        assert_eq!(after(Some(&[NodeId(3)]), None), None);

        let runs = after_failing_at(&[(1, vec![other_model])]);
        let last = runs.of(SHOT).unwrap();
        let none = StandIns::after(last, &graph(), None, None);
        assert_eq!(none, None, "agreeing would not help");
    }

    #[test]
    fn a_refusal_of_the_run_itself_keeps_what_its_stand_ins_need() {
        let runs = after_failing_at(&[(1, vec![missed("a", "0.10", "0.11", &[above("0.05")])])]);
        let last = runs.of(SHOT).unwrap();
        let stand_ins = StandIns::after(last, &graph(), None, None).unwrap();
        let mut confirmation = Confirmation::for_stand_ins(SHOT, None, stand_ins);
        assert_eq!(confirmation.main_button(), "Run for up to $0.11");

        confirmation.refused_again(exactly("0.01"), vec![repeat(1)]);

        assert_eq!(confirmation.needs, [repeat(1), above("0.05")]);
        assert_eq!(confirmation.cost, exactly("0.11"));
        confirmation.refused_again(exactly("0.20"), vec![above("0.11"), repeat(1)]);
        assert_eq!(confirmation.needs, [above("0.11"), repeat(1)]);
        assert_eq!(confirmation.main_button(), "Run for up to $0.20");
    }

    /// On a dark window and on a light one, wherever the pointer is. The main
    /// button is faint while it can't be pressed, as every such button is, and
    /// what it names is written above.
    #[test]
    fn every_text_is_legible() {
        let endpoint = EndpointId("local/a".to_owned());
        let build = file(1, 100);
        let licence = build.licence.clone();
        let manifest = WeightManifest {
            endpoint: endpoint.clone(),
            model: ModelId("a-model".to_owned()),
            files: vec![build],
        };
        let needs = [
            above("0.10"),
            RunNeed::OpenCost { node: NodeId(2) },
            RunNeed::PriceInDoubt {
                node: NodeId(1),
                provider: ProviderId("fal".to_owned()),
                known: usd("0.12"),
                listed: usd("1.20"),
            },
            RunNeed::MediaConsent {
                endpoint: endpoint.clone(),
                terms: Some("it is kept for a day".to_owned()),
            },
            RunNeed::VoiceConsent {
                voice: VoiceId(1),
                name: "Mara".to_owned(),
                recordings: vec![VoiceRecording {
                    recording: BlobHash::of(b"mara"),
                    range: None,
                }],
            },
            RunNeed::Download {
                size: manifest.size(),
                manifest,
            },
            RunNeed::AcceptLicence { endpoint, licence },
            repeat(3),
        ];
        let first = || asked(at_least("0.30"), &needs);
        let ticked = || Confirmation {
            agreed: needs.to_vec(),
            money: Money::Known {
                spent: Spend::default(),
                budget: Some(usd("5")),
            },
            ..first()
        };
        let again = || {
            let mut again = asked(exactly("0.20"), &needs[..1]);
            again.refused_again(at_least("0.30"), needs.to_vec());
            again.money = Money::Unknown;
            again
        };
        let stand_in = || {
            let needs = [above("0.05")];
            let runs = after_failing_at(&[(1, vec![missed("a", "0.10", "0.11", &needs)])]);
            let last = runs.of(SHOT).unwrap();
            let stand_ins = StandIns::after(last, &graph(), None, None).unwrap();
            Confirmation::for_stand_ins(SHOT, None, stand_ins)
        };
        let project = Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name: "A film".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard: Default::default(),
            assets: Vec::new(),
            timeline: Default::default(),
            routing_policy: Default::default(),
        };
        let provider = ProviderId("test".to_owned());
        let clone = || {
            let (sent, provider) = ("mara.wav".to_owned(), provider.clone());
            let waiting = Waiting::Clone {
                voice: VoiceId(1),
                provider,
                sent,
            };
            Confirmation::new(waiting, exactly("0.05"), needs[3..5].to_vec())
        };
        let remove = || {
            let clone = ProviderVoice {
                provider: provider.clone(),
                set: None,
                voice_id: "a-clone".to_owned(),
            };
            let need = RunNeed::RemoveClone {
                clone: clone.clone(),
                name: "Mara".to_owned(),
            };
            Confirmation::new(Waiting::RemoveClone(clone), Estimate::default(), vec![need])
        };
        let states: [(&str, &dyn Fn() -> Confirmation); 6] = [
            ("cloning", &clone),
            ("deleting a clone", &remove),
            ("first asked", &first),
            ("ticked", &ticked),
            ("refused again", &again),
            ("after a failure", &stand_in),
        ];
        for (state, confirmation) in states {
            for theme in [egui::Theme::Dark, egui::Theme::Light] {
                let mut confirmation = confirmation();
                let ctx = Context::default();
                crate::fonts::install(&ctx);
                legible::install(&ctx);
                ctx.set_theme(theme);
                let size = egui::vec2(800.0, 1200.0);
                let mut time = 0.0;
                let mut frame = |events| {
                    // It fades in, and is there to be read for a while.
                    time += 0.25;
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        time: Some(time),
                        events,
                        ..Default::default()
                    };
                    let mut drawn = ctx.run_ui(input, |ui| {
                        confirmation.show(ui.ctx(), &project, false);
                    });
                    // No screen, so no textures to keep.
                    drawn.textures_delta.clear();
                    let run = confirmation.main_button();
                    let faint =
                        !confirmation.is_all_agreed() || matches!(confirmation.money, Money::Asked);
                    drawn.shapes.retain(|drawn| match &drawn.shape {
                        egui::Shape::Text(text) => !faint || text.galley.text() != run,
                        _ => true,
                    });
                    drawn.shapes
                };
                for _ in 0..8 {
                    frame(Vec::new());
                }
                for y in (0..size.y as u16).step_by(9) {
                    let over = egui::pos2(size.x / 2.0 - 200.0, f32::from(y));
                    frame(vec![Event::PointerMoved(over)]);
                    let shapes = frame(Vec::new());
                    let when = format!("{state}, {theme:?}, pointer at {over}");
                    assert_legible(&ctx, shapes, &when);
                }
            }
        }
    }
}
