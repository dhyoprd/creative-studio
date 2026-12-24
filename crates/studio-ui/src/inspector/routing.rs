//! The Inspector's account of a generation Node's Routing: the Endpoint its
//! Job goes to now and why, what ruled the others out, and the pin and the
//! options that change it. The reasons are the engine's, in its words.

use std::collections::BTreeSet;

use egui::{RichText, Role, Ui, WidgetInfo};
use studio_core::{
    CompileWarning, DagNode, EndpointChoice, EndpointDescriptor, ModelChoice, ModelId, Node,
    NodeId, NodePin, ParamValue, Project, Rejection, RejectionReason, Resolution, ResolutionChoice,
    ShotId,
};

use super::{Edit, Outcome};
use crate::compiled::{Compiled, NewCost, estimated};
use crate::node_graph::{ERROR, warning};
use crate::project_settings::preset_name;
use crate::words::sentence;

/// What a Node may be pinned to now, as the engine last said.
#[derive(Debug, Clone)]
pub(crate) struct Choices {
    pub(crate) shot: ShotId,
    pub(crate) node: NodeId,
    /// Every Endpoint that offers its Capability, by id.
    pub(crate) endpoints: Vec<EndpointChoice>,
    /// Their Models, by id.
    pub(crate) models: Vec<ModelChoice>,
}

impl Choices {
    /// How many Endpoints Routing chooses from without a pin.
    fn eligible(&self) -> usize {
        let eligible = |choice: &&EndpointChoice| rules(choice).next().is_none();
        self.endpoints.iter().filter(eligible).count()
    }

    /// The Endpoints Routing doesn't choose from without a pin, by what rules
    /// them out: each set of reasons once, with all the Endpoints it is true
    /// of, in the order of the first of them.
    fn ruled_out(&self) -> Vec<RuledOut<'_>> {
        let mut groups: Vec<RuledOut<'_>> = Vec::new();
        for choice in &self.endpoints {
            let reasons: Vec<&RejectionReason> = rules(choice).collect();
            if reasons.is_empty() {
                continue;
            }
            match groups.iter_mut().find(|group| group.reasons == reasons) {
                Some(group) => group.endpoints.push(&choice.endpoint),
                None => groups.push(RuledOut {
                    reasons,
                    yields: choice.ruled_out.is_empty(),
                    endpoints: vec![&choice.endpoint],
                }),
            }
        }
        groups
    }
}

/// Everything that rules `choice` out for a Node without a pin: first what no
/// pin gets past.
fn rules(choice: &EndpointChoice) -> impl Iterator<Item = &RejectionReason> {
    choice.ruled_out.iter().chain(&choice.against)
}

/// Endpoints ruled out for the same reasons.
#[derive(Debug, PartialEq)]
struct RuledOut<'a> {
    reasons: Vec<&'a RejectionReason>,
    /// A pin wins over them all.
    yields: bool,
    endpoints: Vec<&'a EndpointDescriptor>,
}

/// Draws all of it for `node`, which asks for a Capability.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    node: &Node,
    compiled: Option<&Compiled>,
    choices: Option<&Choices>,
    out: &mut Outcome,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Routing").strong());
        if ui.small_button("Routing Policy…").clicked() {
            out.project_settings = true;
        }
    });
    let errors = compiled.map_or(Vec::new(), |compiled| compiled.errors_of(node.id));
    if let Some((compiled, routed)) = compiled.and_then(|c| Some((c, c.node(node.id)?))) {
        chosen(ui, project, node, compiled, routed, choices);
    } else if errors.is_empty() {
        // Problems of other Nodes keep this one from being routed.
        ui.weak("No Endpoint is chosen until the graph compiles.");
    }
    for error in &errors {
        ui.colored_label(ERROR, error.in_short());
    }
    match choices {
        Some(choices) => ruled_out(ui, node.id, choices, !errors.is_empty()),
        // The engine has yet to say more than compile did.
        None => {
            for Rejection { endpoint, reason } in errors.iter().flat_map(|e| e.rejected()) {
                ui.label(format!("{endpoint}: {reason}"));
            }
        }
    }

    ui.add_space(4.0);
    pin(ui, node, choices, out);
    other_models(ui, node, out);
}

/// The Endpoint the Node's Job goes to now, what that costs, why it is this
/// one, and what its author should know of it.
fn chosen(
    ui: &mut Ui,
    project: &Project,
    node: &Node,
    compiled: &Compiled,
    routed: &DagNode,
    choices: Option<&Choices>,
) {
    let Some(endpoint) = &routed.endpoint else {
        return;
    };
    let (id, model, provider) = (&endpoint.id, &endpoint.model.0, &endpoint.provider.0);
    ui.label(format!("Goes to {id}"));
    ui.label(format!("Model {model}, {provider}, {}", place(endpoint)));
    let cost = match (compiled.new_cost_of(node.id), routed.cost) {
        (Some(NewCost::Cached), Some(cost)) => format!(
            "Cached: a Run costs nothing new. Made again it costs {}.",
            estimated(cost)
        ),
        (Some(NewCost::InFlight), Some(cost)) => format!(
            "Being made: a Run joins the Job under way, which costs {}.",
            estimated(cost)
        ),
        (_, Some(cost)) => format!("New cost {}", estimated(cost)),
        (_, None) => String::new(),
    };
    ui.label(cost);
    ui.label(why(project, node, endpoint, choices));
    for each in &routed.warnings {
        match each {
            // It is what the user chose, and no reason to worry.
            CompileWarning::PinAgainstScore { .. } => ui.label(sentence(&each.to_string())),
            _ => warning(ui, each),
        };
    }
}

/// Why `endpoint` was chosen.
fn why(
    project: &Project,
    node: &Node,
    endpoint: &EndpointDescriptor,
    choices: Option<&Choices>,
) -> String {
    let preset = preset_name(project.routing_policy.preset);
    match &node.pin {
        Some(NodePin::Endpoint(_)) => "Why: this Node is pinned to it.".to_owned(),
        Some(NodePin::Model { model }) if *model == endpoint.model => format!(
            "Why: this Node is pinned to the Model {}, and of its Endpoints this one is best \
             by the preset {preset}.",
            model.0
        ),
        Some(NodePin::Model { .. }) | None => match choices.map(Choices::eligible) {
            Some(1) => "Why: no other Endpoint can take this Job.".to_owned(),
            Some(eligible) if eligible > 1 => {
                format!("Why: it is best of {eligible} eligible Endpoints by the preset {preset}.")
            }
            _ => format!("Why: it is best by the preset {preset}."),
        },
    }
}

fn place(endpoint: &EndpointDescriptor) -> &'static str {
    match endpoint.local {
        true => "on this machine",
        false => "in the cloud",
    }
}

/// The Endpoints ruled out and why: open if they are few, or if they are why
/// the Node doesn't compile.
fn ruled_out(ui: &mut Ui, node: NodeId, choices: &Choices, failed: bool) {
    const FEW: usize = 3;
    let groups = choices.ruled_out();
    let count: usize = groups.iter().map(|group| group.endpoints.len()).sum();
    if count == 0 {
        return;
    }
    let of = choices.endpoints.len();
    egui::CollapsingHeader::new(format!("Ruled out: {count} of {of} Endpoints"))
        .id_salt(("ruled out", node, failed))
        .default_open(failed || count <= FEW)
        .show(ui, |ui| {
            for group in groups {
                for reason in &group.reasons {
                    ui.label(sentence(&reason.to_string()));
                }
                if group.yields {
                    ui.weak("A pin wins over this.");
                }
                for endpoint in group.endpoints {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("•");
                        ui.label(&endpoint.id.0);
                    });
                }
                ui.add_space(4.0);
            }
        });
}

/// The menu that pins the Node to a Model or an Endpoint, or leaves Routing
/// to choose. What can't take the Node's Job is there too, with the reasons,
/// but can't be picked.
fn pin(ui: &mut Ui, node: &Node, choices: Option<&Choices>, out: &mut Outcome) {
    const AUTOMATIC: &str = "Routed automatically";
    ui.horizontal(|ui| {
        ui.label("Endpoint");
        let shown = match &node.pin {
            None => AUTOMATIC.to_owned(),
            Some(NodePin::Endpoint(endpoint)) => endpoint.0.clone(),
            Some(NodePin::Model { model }) => format!("Best of {}", model.0),
        };
        let menu = egui::ComboBox::from_id_salt(("pin", node.id))
            .selected_text(shown)
            .height(400.0)
            .show_ui(ui, |ui| {
                let automatic = ui.selectable_label(node.pin.is_none(), AUTOMATIC);
                if automatic.clicked() && node.pin.is_some() {
                    out.edits.push(Edit::Pin {
                        node: node.id,
                        endpoint: None,
                    });
                }
                match choices {
                    Some(choices) => pins(ui, node, choices, out),
                    None => {
                        ui.weak("Asking what it can be pinned to…");
                    }
                }
            });
        // Named without the Endpoint it shows, as a screen reader should say it.
        menu.response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Pinned Endpoint"));
    });
    if let Some(NodePin::Model { model }) = &node.pin {
        let of = choices.and_then(|choices| choices.models.iter().find(|m| m.model == *model));
        ui.weak(match of.map(|choice| &choice.endpoint) {
            Some(Some(endpoint)) => format!("Best of {} is now {endpoint}.", model.0),
            Some(None) => format!("No Endpoint of {} can take this Job now.", model.0),
            None => "Asking which Endpoint that is…".to_owned(),
        });
    }
}

/// The Models and then the Endpoints to pin to.
fn pins(ui: &mut Ui, node: &Node, choices: &Choices, out: &mut Outcome) {
    if !choices.models.is_empty() {
        ui.separator();
        ui.weak("The best Endpoint of a Model");
    }
    for ModelChoice { model, endpoint } in &choices.models {
        let chosen = matches!(&node.pin, Some(NodePin::Model { model: of }) if of == model);
        let text = format!("Best of {}", model.0);
        let name = format!("Pin the Model {}", model.0);
        if pin_item(ui, endpoint.is_some(), chosen, &text, name) {
            out.edits.push(Edit::PinModel {
                node: node.id,
                model: model.clone(),
                allow_other_models: node.allow_other_models,
            });
        }
        note(ui, |ui| match endpoint {
            Some(endpoint) => {
                ui.weak(format!("now {endpoint}"));
            }
            None => {
                ui.weak("Can't be pinned: none of its Endpoints can take this Job.");
            }
        });
    }
    if !choices.endpoints.is_empty() {
        ui.separator();
        ui.weak("One Endpoint, and no other");
    }
    // Those that work come first.
    let (works, fails): (Vec<_>, Vec<_>) =
        (choices.endpoints.iter()).partition(|choice| choice.ruled_out.is_empty());
    for choice in works.into_iter().chain(fails) {
        let endpoint = &choice.endpoint;
        let chosen = node.pin == Some(NodePin::Endpoint(endpoint.id.clone()));
        let can = choice.ruled_out.is_empty();
        let mut text = format!("{} · {}", endpoint.id, place(endpoint));
        if let Some(cost) = choice.cost {
            text = format!("{text} · {}", estimated(cost));
        }
        if pin_item(ui, can, chosen, &text, format!("Pin {}", endpoint.id)) {
            out.edits.push(Edit::Pin {
                node: node.id,
                endpoint: Some(endpoint.id.clone()),
            });
        }
        note(ui, |ui| {
            for reason in &choice.ruled_out {
                ui.weak(format!("Can't be pinned: {reason}"));
            }
            for rule in choice.against.iter().filter(|_| can) {
                ui.weak(format!("Against the Routing Policy: {rule}"));
            }
        });
    }
}

/// One thing to pin to. Says whether it was picked, and wasn't pinned to yet.
fn pin_item(ui: &mut Ui, enabled: bool, chosen: bool, text: &str, name: String) -> bool {
    let item = ui.add_enabled(enabled, egui::Button::selectable(chosen, text));
    item.widget_info(|| WidgetInfo::selected(Role::Button, enabled, chosen, name.clone()));
    item.clicked() && !chosen
}

/// What there is to know of the item above, set in from it.
fn note(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        ui.vertical(add);
    });
}

/// Whether a Node pinned to a Model may fall back on another. Without such a
/// pin it changes nothing, and the box says so.
fn other_models(ui: &mut Ui, node: &Node, out: &mut Outcome) {
    let model: Option<&ModelId> = match &node.pin {
        Some(NodePin::Model { model }) => Some(model),
        Some(NodePin::Endpoint(_)) | None => None,
    };
    let mut allow = node.allow_other_models;
    let allowed = ui.add_enabled(
        model.is_some(),
        egui::Checkbox::new(&mut allow, "Allow other Models"),
    );
    if allowed.changed()
        && let Some(model) = model
    {
        out.edits.push(Edit::PinModel {
            node: node.id,
            model: model.clone(),
            allow_other_models: allow,
        });
    }
    ui.weak(match &node.pin {
        Some(NodePin::Model { .. }) => {
            "Another Model takes the Job if no Endpoint of the pinned one can."
        }
        Some(NodePin::Endpoint(_)) => "Only for a Model pin: this one keeps to its Endpoint.",
        None => "Only for a Model pin: without a pin, every Model is allowed.",
    });
}

/// The menu of what a Node's resolution param may be, returning the one
/// picked: what the Endpoints offer, and the usual ones if one of them makes
/// any size.
pub(super) fn resolution_menu(
    ui: &mut Ui,
    node: NodeId,
    param: &str,
    label: &str,
    current: ResolutionChoice,
    choices: Option<&Choices>,
) -> Option<ParamValue> {
    let offered = resolutions(choices.map_or(&[], |choices| &choices.endpoints));
    let current_too = match current {
        ResolutionChoice::Named(resolution) => Some(resolution),
        ResolutionChoice::Auto => None,
    };
    let named: BTreeSet<Resolution> = offered.into_iter().chain(current_too).collect();
    let mut picked = None;
    let menu = egui::ComboBox::from_id_salt(("resolution", node, param))
        .selected_text(current.to_string())
        .show_ui(ui, |ui| {
            let all = named.into_iter().map(ResolutionChoice::Named);
            for choice in std::iter::once(ResolutionChoice::Auto).chain(all) {
                let item = ui.selectable_label(choice == current, choice.to_string());
                let name = format!("Resolution {choice}");
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if item.clicked() && choice != current {
                    picked = Some(ParamValue::Resolution(choice));
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    picked
}

/// The usual resolutions, for an Endpoint that makes any size.
const USUAL: [u32; 5] = [480, 720, 1080, 1440, 2160];

fn resolutions(endpoints: &[EndpointChoice]) -> BTreeSet<Resolution> {
    let limits = || endpoints.iter().map(|choice| &choice.endpoint.limits);
    let any_size = endpoints.is_empty() || limits().any(|limits| limits.resolutions.is_empty());
    let usual = USUAL.into_iter().filter(|_| any_size);
    limits()
        .flat_map(|limits| limits.resolutions.iter().copied())
        .chain(usual.filter_map(Resolution::new))
        .collect()
}
