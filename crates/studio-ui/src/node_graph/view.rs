//! `NodeGraphView`: the adapter between the engine's Node Graph and the
//! node-graph widget that draws it (egui-snarl, ADR-0012). It is the only
//! file that names the widget.
//!
//! The widget keeps a copy of the graph to draw it, but that copy is never
//! the truth. Whenever nothing is in flight and no gesture is under way, the
//! copy is made to match the project again. Between those moments the copy
//! may run ahead, so that a dragged Node follows the pointer, and each
//! gesture is turned into one request when it ends. Wires, deletes and adds
//! are never made on the copy at all: they are requested, and appear once the
//! project has them.

use std::collections::{BTreeMap, BTreeSet};

use egui::emath::TSTransform;
use egui::text::LayoutJob;
use egui::{Align, FontSelection, Rect, RichText, TextEdit, TextStyle, Ui};
use egui_snarl::ui::{PinInfo, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget};
use egui_snarl::{InPin, InPinId, NodeId as SnarlId, OutPin, OutPinId, Snarl};
use studio_core::api::NodeOutcome;
use studio_core::{
    Asset, EditorPosition, Node, NodeEditor, NodeGraph, NodeId, NodeTypeDescriptor, NodeTypeId,
    Owned, Owner, PortDecl, PortRef, PortType,
};

use super::{Edit, Outcome, node_type_buttons, port_color, position_of, type_title, warning};
use crate::compiled::{Compiled, NewCost, estimated};
use crate::legible;
use crate::outside::{BRIEF, excerpt};
use crate::runs::{NodeState, Tracked};
use crate::selection::Selection;

/// The smallest zoom of the canvas.
const SMALLEST: f32 = 0.2;
/// The room left around the Nodes when the view is moved to show them, in
/// canvas units.
const MARGIN: f32 = 40.0;

/// One Node as the widget draws it: what to write and which ports to show.
#[derive(Debug, Clone)]
struct Drawn {
    node: NodeId,
    title: String,
    /// Whether the engine has a Node type of this Node's type.
    known: bool,
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    comment: Option<String>,
}

#[derive(Debug, Clone)]
struct Port {
    name: String,
    ty: PortType,
    /// Whether it is an input that may be left unconnected.
    optional: bool,
}

impl Drawn {
    fn of(node: &Node, graph: &NodeGraph, types: &[NodeTypeDescriptor], assets: &[Asset]) -> Drawn {
        let find = |id: &NodeTypeId| types.iter().find(|t| t.id == *id);
        let declared = find(&node.node_type);
        let port = |port: &PortDecl, ty| Port {
            name: port.name.clone(),
            ty,
            optional: port.optional,
        };
        let inputs = |t: &NodeTypeDescriptor| t.inputs.iter().map(|p| port(p, p.ty)).collect();
        // As compile types them, so a wire it would refuse can't be drawn.
        let ty = |p: &PortDecl| {
            let output = PortRef::new(node.id, &p.name);
            graph.output_type(&output, find, assets).unwrap_or(p.ty)
        };
        let outputs = |t: &NodeTypeDescriptor| t.outputs.iter().map(|p| port(p, ty(p))).collect();
        Drawn {
            node: node.id,
            title: format!("{} #{}", type_title(&node.node_type), node.id),
            known: declared.is_some(),
            inputs: declared.map(inputs).unwrap_or_default(),
            outputs: declared.map(outputs).unwrap_or_default(),
            comment: node.editor.comment.clone(),
        }
    }

    fn input(&self, index: usize) -> Option<&Port> {
        self.inputs.get(index)
    }

    fn output(&self, index: usize) -> Option<&Port> {
        self.outputs.get(index)
    }
}

/// A comment being typed.
#[derive(Debug)]
struct Commenting {
    node: NodeId,
    text: String,
    /// The text box has not taken focus yet.
    fresh: bool,
}

/// The widget, and what the adapter remembers about it between frames.
#[derive(Debug)]
pub(super) struct NodeGraphView {
    /// Whose graph it shows.
    of: Option<Owner>,
    snarl: Snarl<Drawn>,
    /// The widget's id for each of the graph's Nodes.
    ids: BTreeMap<NodeId, SnarlId>,
    /// What the project said of each Node's editor metadata when the canvas
    /// last took it on. What the widget shows differently is the user's.
    synced: BTreeMap<NodeId, (EditorPosition, bool)>,
    /// A change of the Nodes' editor metadata is on its way to the engine,
    /// and the canvas has not yet caught up with the project.
    awaiting: bool,
    commenting: Option<Commenting>,
    /// Those whose graph was drawn before. The widget remembers how the
    /// user left the view of each.
    opened: BTreeSet<Owner>,
    /// Says that the view is still ours to choose, as the graph was only just
    /// opened, and where all its Nodes were last drawn.
    fitting: Option<Rect>,
}

impl Default for NodeGraphView {
    fn default() -> NodeGraphView {
        NodeGraphView {
            of: None,
            snarl: Snarl::new(),
            ids: BTreeMap::new(),
            synced: BTreeMap::new(),
            awaiting: false,
            commenting: None,
            opened: BTreeSet::new(),
            fitting: None,
        }
    }
}

/// What the canvas is drawn from, besides the graph.
#[derive(Clone, Copy)]
pub(super) struct Surroundings<'a> {
    /// The Node the workspace has selected.
    pub(super) selected: Option<NodeId>,
    /// Every registered Node type.
    pub(super) types: &'a [NodeTypeDescriptor],
    /// The project's Assets, which say what an Asset source outputs.
    pub(super) assets: &'a [Asset],
    /// What compile last said of this graph, drawn on the Nodes it is about.
    pub(super) compiled: Option<&'a Compiled>,
    /// How its latest Run went, drawn on the Nodes it ran.
    pub(super) run: Option<&'a Tracked>,
    /// Nothing is in flight, so the canvas may take on the project.
    pub(super) settled: bool,
}

impl NodeGraphView {
    /// Draws the Node Graph of `owned` in its `surroundings`, and adds what the
    /// user asks for to `out`.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        owned: Owned<'_>,
        surroundings: Surroundings<'_>,
        out: &mut Outcome,
    ) {
        let Surroundings {
            selected,
            types,
            assets,
            compiled,
            run,
            settled,
        } = surroundings;
        let (owner, graph) = (owned.owner, owned.graph);
        // A label that can be selected takes the press that would drag the
        // Node it is the title of.
        ui.style_mut().interaction.selectable_labels = false;
        // A pointer that is down may be in the middle of a drag.
        let gesture = ui.input(|input| input.pointer.any_down());
        let opening = self.of != Some(owner);
        if opening {
            let mut opened = std::mem::take(&mut self.opened);
            let first = opened.insert(owner) && !graph.nodes.is_empty();
            *self = NodeGraphView {
                of: Some(owner),
                opened,
                fitting: first.then_some(Rect::NOTHING),
                ..NodeGraphView::default()
            };
            self.sync(graph, types, assets);
            ui.ctx().request_repaint();
        } else if ui.input(took_over) {
            self.fitting = None;
        }
        if opening {
            // It has taken on the project just now.
        } else if !gesture && !self.awaiting && self.send_moves(graph, out) {
            // What the user did on the canvas is on its way. Until the
            // project has it, the canvas keeps showing it.
        } else if settled && !gesture {
            self.awaiting = false;
            if self.sync(graph, types, assets) {
                // A new Node is drawn once the widget has measured it.
                ui.ctx().request_repaint();
            }
        }

        let id = ui.scope_id().with(("node_graph", owner));
        let canvas = ui.available_rect_before_wrap();
        let mut clicked = None;
        let mut nodes = Rect::NOTHING;
        let mut viewer = Viewer {
            owned,
            types,
            compiled,
            run,
            selected,
            origin: canvas.min.to_vec2() + egui::vec2(24.0, 24.0),
            canvas,
            fit: self.fitting.filter(Rect::is_positive),
            nodes: &mut nodes,
            clicked: &mut clicked,
            commenting: &mut self.commenting,
            out,
        };
        let style = SnarlStyle {
            collapsible: Some(true),
            min_scale: Some(SMALLEST),
            ..SnarlStyle::new()
        };
        SnarlWidget::new()
            .id(id)
            .style(style)
            .show(&mut self.snarl, &mut viewer, ui);
        if let Some(before) = self.fitting {
            // A Node grows by what compile says of it, which comes later.
            let all_said = settled && compiled.is_some() && nodes == before;
            self.fitting = (!all_said).then_some(nodes);
            if nodes != before {
                ui.ctx().request_repaint();
            }
        }

        if !gesture && !self.awaiting && !self.moves(graph).is_empty() {
            // The widget changed a Node on its own, such as folding it.
            ui.ctx().request_repaint();
        }
        let by_snarl: BTreeMap<SnarlId, NodeId> =
            self.ids.iter().map(|(node, id)| (*id, *node)).collect();
        let picked: Vec<NodeId> = egui_snarl::ui::get_selected_nodes(id, ui.ctx())
            .into_iter()
            .filter_map(|id| by_snarl.get(&id).copied())
            .collect();
        if let Some(node) = clicked {
            out.select = Some(Selection::Node { owner, node });
        }
        self.delete_key(ui, canvas, selected, &picked, out);
    }

    /// Asks for the Nodes the user moved or folded to be saved, as one
    /// change. Says whether it did.
    fn send_moves(&mut self, graph: &NodeGraph, out: &mut Outcome) -> bool {
        let moves = self.moves(graph);
        if moves.is_empty() {
            return false;
        }
        out.edits.push(Edit::SetEditor(moves));
        self.awaiting = true;
        true
    }

    /// Makes the widget's copy match the project's graph: its Nodes, where
    /// each is and whether it is open, and its wires.
    /// Says whether that changed what the widget has.
    fn sync(&mut self, graph: &NodeGraph, types: &[NodeTypeDescriptor], assets: &[Asset]) -> bool {
        let before = (
            self.ids.clone(),
            self.snarl.wires().collect::<BTreeSet<_>>(),
        );
        let live: BTreeSet<NodeId> = graph.nodes.iter().map(|node| node.id).collect();
        let gone: Vec<NodeId> = self
            .ids
            .keys()
            .filter(|node| !live.contains(node))
            .copied()
            .collect();
        for node in gone {
            if let Some(id) = self.ids.remove(&node) {
                self.snarl.remove_node(id);
            }
        }
        self.synced = graph
            .nodes
            .iter()
            .map(|node| (node.id, (node.editor.position, node.editor.collapsed)))
            .collect();
        for node in &graph.nodes {
            let drawn = Drawn::of(node, graph, types, assets);
            let (at, open) = (position_of(node.editor.position), !node.editor.collapsed);
            match self.ids.get(&node.id) {
                Some(id) => {
                    if let Some(info) = self.snarl.get_node_info_mut(*id) {
                        info.value = drawn;
                        info.pos = at;
                        info.open = open;
                    }
                }
                None => {
                    let id = self.snarl.insert_node(at, drawn);
                    self.snarl.open_node(id, open);
                    self.ids.insert(node.id, id);
                }
            }
        }
        let wanted: BTreeSet<(OutPinId, InPinId)> = graph
            .connections
            .iter()
            .filter_map(|connection| self.wire(&connection.from, &connection.to))
            .collect();
        let present: BTreeSet<(OutPinId, InPinId)> = self.snarl.wires().collect();
        for (from, to) in present.difference(&wanted) {
            self.snarl.disconnect(*from, *to);
        }
        for (from, to) in wanted.difference(&present) {
            self.snarl.connect(*from, *to);
        }
        before
            != (
                self.ids.clone(),
                self.snarl.wires().collect::<BTreeSet<_>>(),
            )
    }

    /// The widget's wire for a connection, if both its ports are drawn.
    fn wire(&self, from: &PortRef, to: &PortRef) -> Option<(OutPinId, InPinId)> {
        let (out_id, in_id) = (*self.ids.get(&from.node)?, *self.ids.get(&to.node)?);
        let output = self
            .snarl
            .get_node(out_id)?
            .outputs
            .iter()
            .position(|port| port.name == from.port)?;
        let input = self
            .snarl
            .get_node(in_id)?
            .inputs
            .iter()
            .position(|port| port.name == to.port)?;
        Some((
            OutPinId {
                node: out_id,
                output,
            },
            InPinId { node: in_id, input },
        ))
    }

    /// Every Node that the widget shows somewhere else than it was when the
    /// canvas last took on the project, or in another state, with the
    /// metadata it now has.
    fn moves(&self, graph: &NodeGraph) -> Vec<(NodeId, NodeEditor)> {
        graph
            .nodes
            .iter()
            .filter_map(|node| {
                let info = self.snarl.get_node_info(*self.ids.get(&node.id)?)?;
                let position = EditorPosition {
                    x: info.pos.x.round() as i32,
                    y: info.pos.y.round() as i32,
                };
                let collapsed = !info.open;
                let was = self.synced.get(&node.id)?;
                ((position, collapsed) != *was).then(|| {
                    let editor = NodeEditor {
                        position,
                        collapsed,
                        comment: node.editor.comment.clone(),
                    };
                    (node.id, editor)
                })
            })
            .collect()
    }

    /// Delete takes the selected Nodes off the graph, while the pointer is
    /// over the canvas and no text box is taking keys.
    fn delete_key(
        &self,
        ui: &Ui,
        canvas: egui::Rect,
        selected: Option<NodeId>,
        picked: &[NodeId],
        out: &mut Outcome,
    ) {
        let over = ui
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|at| canvas.contains(at));
        if ui.ctx().text_edit_focused() || !over {
            return;
        }
        let pressed = ui.input(|input| {
            input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
        });
        if pressed {
            let doomed: BTreeSet<NodeId> =
                selected.into_iter().chain(picked.iter().copied()).collect();
            out.edits.extend(doomed.into_iter().map(Edit::RemoveNode));
        }
    }
}

/// Whether the user did something this frame that may be about the view.
fn took_over(input: &egui::InputState) -> bool {
    input.pointer.any_pressed()
        || input.smooth_scroll_delta() != egui::Vec2::ZERO
        || input.zoom_delta() != 1.0
}

/// `view` if it shows `nodes` whole on `canvas`, or else one that does, as far
/// as the smallest zoom allows.
fn showing(nodes: Rect, canvas: Rect, view: TSTransform) -> TSTransform {
    if canvas.contains_rect(view * nodes) {
        return view;
    }
    let room = (canvas.size() / nodes.expand(MARGIN).size()).min_elem();
    let scaling = room.clamp(SMALLEST, view.scaling.max(SMALLEST));
    let translation = canvas.center().to_vec2() - nodes.center().to_vec2() * scaling;
    TSTransform::new(translation, scaling)
}

/// What the widget asks of the adapter while it draws.
struct Viewer<'a> {
    owned: Owned<'a>,
    types: &'a [NodeTypeDescriptor],
    /// What compile says of the graph, drawn on the Nodes it is about.
    compiled: Option<&'a Compiled>,
    /// How its latest Run went, drawn on the Nodes it ran.
    run: Option<&'a Tracked>,
    /// The Node the workspace has selected.
    selected: Option<NodeId>,
    /// Where the canvas puts its origin while it holds no Node, so that the
    /// first Node is drawn in view, as the widget would otherwise centre
    /// an empty canvas on the window's corner.
    origin: egui::Vec2,
    /// Where the canvas is on screen.
    canvas: Rect,
    /// What has to be in view, in the canvas' own coordinates, while the view
    /// isn't the user's yet.
    fit: Option<Rect>,
    /// Around all Nodes drawn this frame, in the canvas' own coordinates.
    nodes: &'a mut Rect,
    /// The Node a click landed on this frame.
    clicked: &'a mut Option<NodeId>,
    commenting: &'a mut Option<Commenting>,
    out: &'a mut Outcome,
}

impl Viewer<'_> {
    fn core_editor(&self, node: NodeId) -> NodeEditor {
        self.owned
            .graph
            .node(node)
            .map(|node| node.editor.clone())
            .unwrap_or_default()
    }

    /// The button that keeps what `output` of `node` gives as an Asset, off
    /// with the reason while it can't be.
    fn keep_button(&mut self, ui: &mut Ui, node: &Drawn, output: &Port) {
        let text = match &node.outputs[..] {
            [_] => "Keep as Asset".to_owned(),
            _ => format!("Keep “{}” as Asset", output.name),
        };
        let why_not = if output.ty.is_media() {
            self.compiled
                .map_or(Some("The Node Graph is being looked at"), |compiled| {
                    compiled.why_no_result(node.node)
                })
        } else {
            Some("Only pictures, video, audio and 3D can be an Asset")
        };
        let button = ui.add_enabled(why_not.is_none(), egui::Button::new(text));
        if button.clicked() {
            let output = PortRef::new(node.node, &output.name);
            self.out.edits.push(Edit::Keep(output));
            ui.close();
        }
        if let Some(why_not) = why_not {
            button.on_disabled_hover_text(why_not);
        }
    }
}

impl SnarlViewer<Drawn> for Viewer<'_> {
    fn title(&mut self, node: &Drawn) -> String {
        node.title.clone()
    }

    fn inputs(&mut self, node: &Drawn) -> usize {
        node.inputs.len()
    }

    fn outputs(&mut self, node: &Drawn) -> usize {
        node.outputs.len()
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        snarl: &mut Snarl<Drawn>,
    ) -> impl SnarlPin + 'static {
        match snarl[pin.id.node].input(pin.id.input) {
            Some(port) => {
                ui.label(&port.name);
                if port.optional && pin.remotes.is_empty() {
                    ui.weak("optional");
                }
                pin_of(port.ty)
            }
            None => PinInfo::circle(),
        }
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        snarl: &mut Snarl<Drawn>,
    ) -> impl SnarlPin + 'static {
        match snarl[pin.id.node].output(pin.id.output) {
            Some(port) => {
                ui.label(&port.name);
                pin_of(port.ty)
            }
            None => PinInfo::circle(),
        }
    }

    fn current_transform(&mut self, to_global: &mut TSTransform, snarl: &mut Snarl<Drawn>) {
        if snarl.nodes().next().is_none() {
            *to_global = TSTransform::from_translation(self.origin);
        } else if let Some(nodes) = self.fit {
            *to_global = showing(nodes, self.canvas, *to_global);
        }
    }

    fn node_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<Drawn>,
    ) -> egui::Frame {
        if self.selected.is_some() && self.selected == snarl.get_node(node).map(|n| n.node) {
            default.stroke(egui::Stroke::new(2.0, SELECTED))
        } else {
            default
        }
    }

    fn final_node_rect(
        &mut self,
        node: egui_snarl::NodeId,
        rect: egui::Rect,
        ui: &mut Ui,
        snarl: &mut Snarl<Drawn>,
    ) {
        *self.nodes |= rect;
        // The widget selects only with a modifier key, so a plain click on a
        // Node is looked for here, in the canvas' own coordinates.
        let to_global = ui.ctx().layer_transform_to_global(ui.layer_id());
        let at = ui
            .input(|input| input.pointer.interact_pos())
            .map(|at| to_global.map_or(at, |to_global| to_global.inverse() * at));
        let clicked = ui.input(|input| input.pointer.primary_clicked());
        if clicked && at.is_some_and(|at| rect.contains(at)) {
            *self.clicked = snarl.get_node(node).map(|drawn| drawn.node);
        }
    }

    fn has_body(&mut self, node: &Drawn) -> bool {
        !node.known
            || self.compiled.is_some_and(|compiled| {
                compiled.endpoint_of(node.node).is_some()
                    || !compiled.errors_of(node.node).is_empty()
            })
            || self.run.is_some_and(|run| run.node(node.node).is_some())
            || node.comment.is_some()
            || self
                .commenting
                .as_ref()
                .is_some_and(|c| c.node == node.node)
    }

    fn show_body(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        snarl: &mut Snarl<Drawn>,
    ) {
        let drawn = &snarl[node];
        // The widget lays a body out as a row, in which text never wraps.
        ui.vertical(|ui| {
            // A long reason wraps instead of widening the Node.
            ui.set_max_width(BODY_WIDTH);
            if !drawn.known {
                ui.weak("This Node type is not registered");
            }
            if let Some(compiled) = self.compiled {
                routing(ui, compiled, drawn.node);
            }
            if let Some(run) = self.run {
                if let Some(state) = run.node(drawn.node) {
                    run_state(ui, state);
                }
                if let Some(fallback) = run.fallback(drawn.node) {
                    ui.label(format!("Fell back to {}", fallback.ran_on));
                }
            }
            // Last, as they may be long, and what is short is looked for most.
            if let Some(compiled) = self.compiled {
                remarks(ui, compiled, drawn.node);
            }
            if let Some(commenting) = self
                .commenting
                .as_mut()
                .filter(|commenting| commenting.node == drawn.node)
            {
                let response = ui.add(
                    TextEdit::multiline(&mut commenting.text)
                        .id_salt(("comment", drawn.node))
                        .hint_text("Comment")
                        .desired_rows(2)
                        .desired_width(BODY_WIDTH),
                );
                let name = format!("Comment on {}", drawn.title);
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, true, name.clone())
                });
                if commenting.fresh {
                    response.request_focus();
                    commenting.fresh = false;
                }
                let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
                if (response.lost_focus() || cancelled)
                    && let Some(done) = self.commenting.take()
                    && !cancelled
                {
                    let editor = NodeEditor {
                        comment: Some(done.text),
                        ..self.core_editor(done.node)
                    };
                    self.out
                        .edits
                        .push(Edit::SetEditor(vec![(done.node, editor)]));
                }
            } else if let Some(comment) = &drawn.comment {
                ui.label(RichText::new(comment).italics());
            }
        });
    }

    fn has_graph_menu(&mut self, _pos: egui::Pos2, _snarl: &mut Snarl<Drawn>) -> bool {
        true
    }

    fn show_graph_menu(&mut self, _pos: egui::Pos2, ui: &mut Ui, _snarl: &mut Snarl<Drawn>) {
        ui.label("Add Node");
        node_type_buttons(ui, self.types, self.owned, self.out);
    }

    fn has_node_menu(&mut self, _node: &Drawn) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        snarl: &mut Snarl<Drawn>,
    ) {
        let drawn = snarl[node].clone();
        let editor = self.core_editor(drawn.node);
        let fold = if editor.collapsed {
            "Expand"
        } else {
            "Collapse"
        };
        if ui.button(fold).clicked() {
            let editor = NodeEditor {
                collapsed: !editor.collapsed,
                ..editor.clone()
            };
            self.out
                .edits
                .push(Edit::SetEditor(vec![(drawn.node, editor)]));
            ui.close();
        }
        if ui.button("Edit comment").clicked() {
            *self.commenting = Some(Commenting {
                node: drawn.node,
                text: editor.comment.clone().unwrap_or_default(),
                fresh: true,
            });
            ui.close();
        }
        for output in &drawn.outputs {
            self.keep_button(ui, &drawn, output);
        }
        if ui.button("Delete Node").clicked() {
            self.out.edits.push(Edit::RemoveNode(drawn.node));
            ui.close();
        }
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<Drawn>) {
        let (source, target) = (&snarl[from.id.node], &snarl[to.id.node]);
        let (Some(output), Some(input)) =
            (source.output(from.id.output), target.input(to.id.input))
        else {
            return;
        };
        if !input.ty.accepts(output.ty) {
            self.out.refused = Some(format!(
                "Can't connect {} to {}: “{}” of {} makes {}, but “{}” of {} takes {}.",
                output.ty,
                input.ty,
                output.name,
                source.title,
                output.ty,
                input.name,
                target.title,
                input.ty,
            ));
            return;
        }
        self.out.edits.push(Edit::Connect {
            from: PortRef::new(source.node, &output.name),
            to: PortRef::new(target.node, &input.name),
        });
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<Drawn>) {
        if let Some(edit) = disconnection(snarl, from.id, to.id) {
            self.out.edits.push(edit);
        }
    }

    fn drop_inputs(&mut self, pin: &InPin, snarl: &mut Snarl<Drawn>) {
        for remote in &pin.remotes {
            if let Some(edit) = disconnection(snarl, *remote, pin.id) {
                self.out.edits.push(edit);
            }
        }
    }

    fn drop_outputs(&mut self, pin: &OutPin, snarl: &mut Snarl<Drawn>) {
        for remote in &pin.remotes {
            if let Some(edit) = disconnection(snarl, pin.id, *remote) {
                self.out.edits.push(edit);
            }
        }
    }
}

/// Where compile sends the Job of a Node, and what that would add to what is
/// paid for.
fn routing(ui: &mut Ui, compiled: &Compiled, node: NodeId) {
    if let Some(endpoint) = compiled.endpoint_of(node) {
        ui.label(&endpoint.id.0);
    }
    if let Some(cost) = compiled.new_cost_of(node) {
        let cost = match cost {
            NewCost::Cached => "cached".to_owned(),
            NewCost::InFlight => "being made".to_owned(),
            NewCost::Costs(cost) => estimated(cost),
        };
        ui.label(RichText::new(cost).text_style(TextStyle::Monospace));
    }
}

/// What to know of how a Node compiles, and why it doesn't.
fn remarks(ui: &mut Ui, compiled: &Compiled, node: NodeId) {
    let warnings = compiled.node(node).map_or(&[][..], |node| &node.warnings);
    for each in warnings {
        // The Inspector says the others.
        if !each.is_a_remark() {
            warning(ui, each);
        }
    }
    for error in compiled.errors_of(node) {
        let ruled_out = error.rejected().len();
        if ruled_out <= FEW_REASONS {
            ui.colored_label(legible::error(ui.visuals()), error.to_string());
        } else {
            let text = format!("{}. The Inspector says why.", error.in_short());
            ui.colored_label(legible::error(ui.visuals()), text);
        }
    }
}

/// With more Endpoints ruled out than this, a Node leaves the reasons to the
/// Inspector.
const FEW_REASONS: usize = 2;

/// What a Run says of a Node: how far along it is, or how it ended.
fn run_state(ui: &mut Ui, state: &NodeState) {
    match state {
        NodeState::UnderWay(at) => {
            // One text, for a screen reader to read as one.
            let mut text = LayoutJob::default();
            let mut add = |part: RichText| {
                part.append_to(&mut text, ui.style(), FontSelection::Default, Align::Center);
            };
            add(RichText::new(at.doing()));
            if let Some(percent) = at.percent() {
                add(RichText::new(format!(" {percent}%")).text_style(TextStyle::Monospace));
            }
            ui.label(text);
        }
        NodeState::Done(NodeOutcome::Executed) => {
            ui.colored_label(legible::legible(EXECUTED, ui.visuals()), "Executed");
        }
        NodeState::Done(NodeOutcome::MemoryHit) => {
            ui.colored_label(legible::legible(CACHED, ui.visuals()), "Cache hit (memory)");
        }
        NodeState::Done(NodeOutcome::DiskHit) => {
            ui.colored_label(legible::legible(CACHED, ui.visuals()), "Cache hit (disk)");
        }
        NodeState::Done(NodeOutcome::Failed { reason, missed, .. }) => {
            ui.colored_label(legible::error(ui.visuals()), "Failed");
            // A long reason wraps instead of widening the Node, and one from
            // a Provider may be longer than any Node should be.
            ui.colored_label(legible::error(ui.visuals()), excerpt(reason, BRIEF));
            // The best of the Endpoints it could have gone to.
            if let Some(missed) = missed.first() {
                ui.label(excerpt(&format!("Not tried: {missed}"), BRIEF));
            }
        }
        NodeState::Done(NodeOutcome::Skipped) => {
            ui.label("Skipped");
        }
    }
}

/// How wide a Node's body may be, in canvas units: with the longest port names
/// on either side of it, the Node stays clear of the one the engine puts
/// beside it.
const BODY_WIDTH: f32 = 120.0;

/// The colour of a Node that ran, and of one whose outputs were reused.
const EXECUTED: egui::Color32 = egui::Color32::from_rgb(0x5B, 0xBE, 0x6B);
const CACHED: egui::Color32 = egui::Color32::from_rgb(0x3F, 0xC1, 0xC0);

/// The request that removes the wire from `from` to `to`.
fn disconnection(snarl: &Snarl<Drawn>, from: OutPinId, to: InPinId) -> Option<Edit> {
    let source = snarl.get_node(from.node)?;
    let target = snarl.get_node(to.node)?;
    Some(Edit::Disconnect {
        from: PortRef::new(source.node, &source.output(from.output)?.name),
        to: PortRef::new(target.node, &target.input(to.input)?.name),
    })
}

/// The outline of the selected Node.
const SELECTED: egui::Color32 = egui::Color32::from_rgb(0xF2, 0xC9, 0x4C);

/// A pin coloured by what flows through it, and its wires the same.
fn pin_of(ty: PortType) -> PinInfo {
    let colour = port_color(ty);
    PinInfo::circle().with_fill(colour).with_wire_color(colour)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiled::tests::one_node;
    use crate::legible::tests::assert_legible_everywhere;
    use crate::runs::UnderWay;
    use studio_core::{
        Capability, CompileError, CompileWarning, EndpointId, Reach, Rejection, RejectionReason,
        ShotId,
    };

    #[test]
    fn a_node_is_legible_with_all_that_it_can_say_at_once() {
        let one = EndpointId("test/one".to_owned());
        let warned = one_node(
            vec![CompileWarning::PinAgainstPolicy {
                rule: RejectionReason::OutOfReach {
                    reach: Reach::LocalOnly,
                },
            }],
            false,
        );
        let cached = one_node(Vec::new(), true);
        let refused = CompileError::NoEligibleEndpoint {
            node: NodeId(1),
            capability: Capability::TextToVideo,
            rejected: vec![Rejection {
                endpoint: one,
                reason: RejectionReason::OutOfReach {
                    reach: Reach::LocalOnly,
                },
            }],
        };
        let refused = Compiled::invalid(ShotId(1).into(), vec![refused]);
        let failed = NodeOutcome::Failed {
            reason: "503".to_owned(),
            failure: None,
            tried: Vec::new(),
            missed: Vec::new(),
        };
        let states = [
            NodeState::UnderWay(UnderWay::default()),
            NodeState::Done(NodeOutcome::Executed),
            NodeState::Done(NodeOutcome::MemoryHit),
            NodeState::Done(NodeOutcome::DiskHit),
            NodeState::Done(NodeOutcome::Skipped),
            NodeState::Done(failed),
        ];

        assert_legible_everywhere(|ui| {
            for compiled in [&warned, &cached, &refused] {
                routing(ui, compiled, NodeId(1));
                remarks(ui, compiled, NodeId(1));
            }
            for state in &states {
                run_state(ui, state);
            }
        });
    }
}
