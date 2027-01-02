//! The Node Graph panel: that of the selected Shot or Cue, drawn as Nodes with
//! typed, colour-coded ports and wires. It draws a [`NodeGraph`] and hands
//! back what the user asked for as [`Edit`]s; it sends nothing itself.
//!
//! Only [`view`] knows which node-graph widget draws the canvas, so swapping
//! it stays local to that file (ADR-0012).

mod view;

use egui::{Color32, RichText, Ui};
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    AssetId, CompileWarning, EditorPosition, NodeEditor, NodeId, NodeTypeDescriptor, NodeTypeId,
    Owned, Owner, ParamValue, PortRef, PortType, Project, ProjectId,
};

use crate::Panel;
use crate::assets;
use crate::compiled::{Compiled, estimated};
use crate::legible;
use crate::runs::{Phase, Runs};
use crate::selection::Selection;
use crate::words::full_name;
use view::{NodeGraphView, Surroundings};

/// A change the user made to a Node Graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    AddNode(NodeTypeId),
    /// A Node of the type that sources an Asset, with `param` set to it.
    AddAssetSource {
        node_type: NodeTypeId,
        param: String,
        asset: AssetId,
    },
    RemoveNode(NodeId),
    Connect {
        from: PortRef,
        to: PortRef,
    },
    Disconnect {
        from: PortRef,
        to: PortRef,
    },
    /// Keep what this output gives as an Asset.
    Keep(PortRef),
    /// New editor metadata for each of these Nodes, as one change.
    SetEditor(Vec<(NodeId, NodeEditor)>),
}

impl Edit {
    /// The API command that makes this change to `owner` of `project`.
    pub(crate) fn command(self, project: ProjectId, owner: Owner) -> Command {
        match self {
            Edit::AddNode(node_type) => Command::AddNode {
                project,
                owner,
                node_type,
                params: Default::default(),
            },
            Edit::AddAssetSource {
                node_type,
                param,
                asset,
            } => Command::AddNode {
                project,
                owner,
                node_type,
                params: [(param, ParamValue::Asset(asset))].into(),
            },
            Edit::RemoveNode(node) => Command::RemoveNode {
                project,
                owner,
                node,
            },
            Edit::Connect { from, to } => Command::Connect {
                project,
                owner,
                from,
                to,
            },
            Edit::Disconnect { from, to } => Command::Disconnect {
                project,
                owner,
                from,
                to,
            },
            Edit::Keep(output) => Command::KeepAsAsset {
                project,
                owner,
                output,
                name: None,
            },
            Edit::SetEditor(nodes) => Command::SetNodeEditor {
                project,
                owner,
                nodes: nodes
                    .into_iter()
                    .map(|(node, editor)| studio_core::api::NodeEditorUpdate { node, editor })
                    .collect(),
            },
        }
    }
}

/// What the user asked of a Run of the Shot or Cue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunAction {
    /// Run the whole graph.
    Whole,
    /// Run only these Nodes and the Nodes that feed them.
    Targets(Vec<NodeId>),
    /// Cancel the Run under way.
    Cancel,
}

/// What the panel is drawn from, besides the selected Shot or Cue itself.
#[derive(Clone, Copy)]
pub(crate) struct Shown<'a> {
    /// The registered Node types, which the add-Node menu lists.
    pub(crate) types: &'a [NodeTypeDescriptor],
    /// What compile last said of a graph, drawn over the Nodes it is
    /// about.
    pub(crate) compiled: Option<&'a Compiled>,
    /// How the latest Run went, drawn on the Nodes it ran.
    pub(crate) runs: &'a Runs,
    /// A Run waits for the user to agree to what it needs, so none can be
    /// asked for.
    pub(crate) confirming: bool,
    /// Nothing is in flight, so the canvas may take on whatever the project
    /// now holds.
    pub(crate) settled: bool,
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// Changes to the Node Graph, in the order the user made them.
    pub(crate) edits: Vec<Edit>,
    pub(crate) select: Option<Selection>,
    pub(crate) run: Option<RunAction>,
    /// Why something the user tried was refused before it was ever sent.
    pub(crate) refused: Option<String>,
}

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct NodeGraphPanel {
    view: NodeGraphView,
}

impl NodeGraphPanel {
    /// Draws the panel for the Shot or Cue of `project` that `selection` is in.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selection: Selection,
        shown: Shown<'_>,
    ) -> Outcome {
        let Shown {
            types,
            compiled,
            runs,
            confirming,
            settled,
        } = shown;
        let mut out = Outcome::default();
        let Some(owned) = selection.owned_in(project) else {
            ui.centered_and_justified(|ui| ui.heading(Panel::NodeGraph.empty_heading()));
            return out;
        };
        let owner = owned.owner;
        let compiled = compiled.and_then(|compiled| compiled.of(owner));
        let run = runs.of(owner);
        // It wraps: the costs come last, and are not to be cut off.
        ui.horizontal_wrapped(|ui| {
            let name = full_name(project, owner).unwrap_or_default();
            ui.label(RichText::new(name).strong());
            ui.menu_button("Add Node", |ui| {
                node_type_buttons(ui, types, owned, &mut out);
            });
            let idle = runs.is_idle() && !confirming;
            run_controls(ui, project, runs, idle, (owner, selection.node()), &mut out);
            if let Some(compiled) = compiled {
                run_cost(ui, compiled);
            }
        });
        if let Some(compiled) = compiled {
            for error in compiled.errors_of_graph(owned.graph) {
                ui.colored_label(legible::error(ui.visuals()), error.to_string());
            }
        }
        let surroundings = Surroundings {
            selected: selection.node(),
            types,
            assets: &project.assets,
            compiled,
            run,
            settled,
        };
        let canvas = ui.available_rect_before_wrap();
        self.view.show(ui, owned, surroundings, &mut out);
        if let Some(asset) = assets::drop_target(ui, canvas) {
            match assets::source_type(types) {
                Some((node_type, param)) => out.edits.push(Edit::AddAssetSource {
                    node_type,
                    param,
                    asset,
                }),
                None => out.refused = Some("No Node type takes an Asset.".to_owned()),
            }
        }
        out
    }
}

/// A warning of compile, in its words. Its first word says that it is one,
/// not only the colour.
pub(crate) fn warning(ui: &mut Ui, warning: &CompileWarning) -> egui::Response {
    ui.colored_label(
        legible::warning(ui.visuals()),
        format!("Warning: {warning}"),
    )
}

/// The buttons that Run `owner`, Run only its `selected` Node and cancel, and
/// how its latest Run is going. Another may be asked for if they are `idle`.
fn run_controls(
    ui: &mut Ui,
    project: &Project,
    runs: &Runs,
    idle: bool,
    (owner, selected): (Owner, Option<NodeId>),
    out: &mut Outcome,
) {
    if ui.add_enabled(idle, egui::Button::new("Run")).clicked() {
        out.run = Some(RunAction::Whole);
    }
    let only = ui.add_enabled(
        idle && selected.is_some(),
        egui::Button::new("Run selected"),
    );
    if only.clicked()
        && let Some(node) = selected
    {
        out.run = Some(RunAction::Targets(vec![node]));
    }
    let cancellable = runs.active().is_some() && !runs.is_cancelling();
    if ui
        .add_enabled(cancellable, egui::Button::new("Cancel"))
        .clicked()
    {
        out.run = Some(RunAction::Cancel);
    }
    if let Some(run) = runs.of(owner) {
        let (text, colour) = match run.phase() {
            Phase::Running { cancelling: false } => ("Running", None),
            Phase::Running { cancelling: true } => ("Cancelling", None),
            Phase::Over(RunOutcome::Succeeded) => ("Run succeeded", None),
            Phase::Over(RunOutcome::Failed { .. }) => {
                ("Run failed", Some(legible::error(ui.visuals())))
            }
            Phase::Over(RunOutcome::Cancelled) => ("Run cancelled", None),
        };
        let text = RichText::new(text);
        ui.label(match colour {
            Some(colour) => text.color(colour),
            None => text,
        });
    } else if let Some(other) = runs.active_owner() {
        // The buttons are off, and no Run of this one says why.
        let name = full_name(project, other).unwrap_or_else(|| other.to_string());
        ui.weak(format!("{name} is running"));
    }
}

/// What a Run of the whole graph would cost, and what it would add to what is
/// already paid for, in the panel's header.
fn run_cost(ui: &mut Ui, compiled: &Compiled) {
    match compiled.full_cost() {
        Some(cost) => {
            ui.label(
                RichText::new(format!("Estimated cost {}", estimated(cost)))
                    .text_style(egui::TextStyle::Monospace),
            );
            if let Some(new_cost) = compiled.new_cost() {
                ui.label(
                    RichText::new(format!("New cost {}", estimated(new_cost)))
                        .text_style(egui::TextStyle::Monospace),
                );
            }
        }
        None => {
            ui.label("Estimated cost unknown until the graph compiles");
        }
    }
}

/// How far the menu of Node types stays from the bottom of the window.
const MENU_MARGIN: f32 = 16.0;
/// How high it is at least, if it scrolls. egui moves it up if need be.
const MENU_LEAST_HEIGHT: f32 = 240.0;

/// One button per Node type that the graph of `owned` may have, each adding a
/// Node of that type.
fn node_type_buttons(
    ui: &mut Ui,
    types: &[NodeTypeDescriptor],
    owned: Owned<'_>,
    out: &mut Outcome,
) {
    if types.is_empty() {
        ui.weak("No Node types are registered");
    }
    let needs_set = |node_type: &NodeTypeDescriptor| {
        node_type.reads_set || node_type.inputs.iter().any(|p| p.ty == PortType::Set)
    };
    let fits = |node_type: &&NodeTypeDescriptor| owned.set.is_some() || !needs_set(node_type);
    // There are more of them than a small window is high.
    let room = ui.ctx().content_rect().bottom() - ui.cursor().top() - MENU_MARGIN;
    let height = room.max(MENU_LEAST_HEIGHT);
    egui::ScrollArea::vertical()
        .max_height(height)
        .min_scrolled_height(height)
        .show(ui, |ui| {
            for node_type in types.iter().filter(fits) {
                if ui.button(type_title(&node_type.id)).clicked() {
                    out.edits.push(Edit::AddNode(node_type.id.clone()));
                    ui.close();
                }
            }
        });
}

/// A Node type's name as the user reads it: `text_to_video` is "Text to
/// video", and `image_to_3d` is "Image to 3D".
pub(crate) fn type_title(id: &NodeTypeId) -> String {
    let words = id.0.split(['_', '-']).map(|word| match word {
        "3d" => "3D",
        word => word,
    });
    let words = Vec::from_iter(words).join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => words,
    }
}

/// The colour of a port, and of the wires from and to it, by what flows
/// through it. Each type has its own, so a wire says what it carries.
pub(crate) fn port_color(ty: PortType) -> Color32 {
    match ty {
        PortType::Text => Color32::from_rgb(0xE0, 0xA4, 0x3A),
        PortType::Image => Color32::from_rgb(0x5B, 0xBE, 0x6B),
        PortType::Video => Color32::from_rgb(0x4C, 0x9B, 0xE8),
        PortType::Audio => Color32::from_rgb(0xB1, 0x7B, 0xE0),
        PortType::Frames => Color32::from_rgb(0x3F, 0xC1, 0xC0),
        // No Node has a pin of it.
        PortType::Faces | PortType::FaceEmbedding => Color32::GRAY,
        PortType::PoseTrack => Color32::from_rgb(0xE8, 0x6A, 0x8D),
        PortType::Camera => Color32::from_rgb(0xC6, 0xD1, 0x4E),
        PortType::Set => Color32::from_rgb(0x7E, 0x8C, 0xF2),
        PortType::Words => Color32::from_rgb(0xE8, 0x8B, 0x5A),
        PortType::ThreeD => Color32::from_rgb(0x9A, 0xA7, 0xB8),
    }
}

/// Where a Node is drawn, as an egui position.
fn position_of(position: EditorPosition) -> egui::Pos2 {
    egui::pos2(position.x as f32, position.y as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_port_type_has_its_own_colour() {
        let types = [
            PortType::Text,
            PortType::Image,
            PortType::Video,
            PortType::Audio,
            PortType::Frames,
            PortType::PoseTrack,
            PortType::Camera,
            PortType::Set,
            PortType::Words,
            PortType::ThreeD,
        ];

        let colours: std::collections::BTreeSet<_> =
            types.iter().map(|ty| port_color(*ty).to_array()).collect();

        assert_eq!(colours.len(), types.len());
    }

    #[test]
    fn a_node_type_reads_as_words() {
        assert_eq!(
            type_title(&NodeTypeId::new("text_to_video")),
            "Text to video"
        );
        assert_eq!(type_title(&NodeTypeId::new("prompt")), "Prompt");
    }
}
