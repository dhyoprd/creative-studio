//! The Inspector: the selected Node's params, whether it is an Output Node,
//! for a generation Node its Routing and a re-roll; and
//! the Takes of the selected Shot or Cue, of which it selects one. It
//! draws what the project holds and hands back what the user asked for as
//! [`Edit`]s; it sends nothing itself and holds no project data.
//!
//! A box being typed into keeps its text here until it lets go, and only then
//! asks for the change, so that one edit is one undo step.

use std::collections::BTreeMap;

use egui::{RichText, Role, Ui, WidgetInfo};
use studio_core::api::Command;
use studio_core::{
    Asset, AssetId, CAMERA_FIT_PARAM, CameraFit, Capability, CharacterId, ControlKind,
    DURATION_PARAM, DriftSource, EditRate, EndpointDescriptor, EndpointId, FRAME_SIZE_PARAM,
    Format, Millionths, ModelId, Node, NodeGraph, NodeId, NodeTypeDescriptor, Owned, Owner,
    ParamKind, ParamRange, ParamValue, Place, Project, ProjectId, RESOLUTION_PARAM, Rational,
    Resolution, ResolutionChoice, SetHolder, Share, Strength, TakeId, ThreeDKind, VoiceChoice,
};

use crate::characters::Target;
use crate::compiled::Compiled;
use crate::drafts::{Drafts, Entry};
use crate::drift::{self, Scores};
use crate::legible::aside;
use crate::node_graph::type_title;
use crate::pictures::Pictures;
use crate::rows::action;
use crate::selection::Selection;
use crate::terms;
use crate::viewport::Viewport;
use crate::words::kind;
use crate::{Panel, set_parts, set_viewport, timeline};

mod asset;
mod camera;
mod cast;
mod clip;
mod inputs;
pub(crate) mod passes;
mod routing;
mod set_item;
mod voice;

pub(crate) use routing::Choices;

/// A change the user made to the selected Node, or to which Take of its Shot
/// or Cue is selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    /// Sets a param, or without a value returns it to its default.
    SetParam {
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    },
    SetOutput {
        node: NodeId,
        output: bool,
    },
    /// Pins the Node to an Endpoint, or without one unpins it.
    Pin {
        node: NodeId,
        endpoint: Option<EndpointId>,
    },
    /// Pins the Node to the best Endpoint of a Model.
    PinModel {
        node: NodeId,
        model: ModelId,
        allow_other_models: bool,
    },
    Reroll(NodeId),
    /// Makes this Take the one the Clips follow.
    SelectTake(TakeId),
}

impl Edit {
    /// The API command that makes this change to `owner` of `project`.
    pub(crate) fn command(self, project: ProjectId, owner: Owner) -> Command {
        match self {
            Edit::SetParam { node, name, value } => Command::SetParam {
                project,
                owner,
                node,
                name,
                value,
            },
            Edit::SetOutput { node, output } => Command::SetOutputNode {
                project,
                owner,
                node,
                output,
            },
            Edit::Pin { node, endpoint } => Command::PinEndpoint {
                project,
                owner,
                node,
                endpoint,
            },
            Edit::PinModel {
                node,
                model,
                allow_other_models,
            } => Command::SetNodeRouting {
                project,
                owner,
                node,
                model: Some(model),
                allow_other_models,
            },
            Edit::Reroll(node) => Command::Reroll {
                project,
                owner,
                node,
            },
            Edit::SelectTake(take) => Command::SelectTake {
                project,
                owner,
                take,
            },
        }
    }
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) edits: Vec<Edit>,
    /// Changes to the selected Clip, which the Timeline shows too.
    pub(crate) timeline: Vec<timeline::Edit>,
    /// A change to the Shot's virtual camera.
    pub(crate) camera: Option<set_viewport::Edit>,
    /// A change of what is in the Shot's Set, or of how a 3D Asset is in all.
    pub(crate) arrange: Option<Command>,
    /// The user wants the project's settings, where its Routing Policy is.
    pub(crate) project_settings: bool,
    /// The user wants to see to the project's Characters.
    pub(crate) characters: Option<Target>,
    /// The Take to play.
    pub(crate) play: Option<TakeId>,
    /// What they want after looking at the scores of the Takes.
    pub(crate) scores: drift::Outcome,
    /// Why something the user typed was refused before it was ever sent.
    pub(crate) refused: Option<String>,
}

/// The Takes of a Shot or Cue, newest first, with the selected one marked and a
/// button to select each of the others, and how well each of a Shot's kept its
/// Characters.
fn takes(ui: &mut Ui, project: &Project, owned: Owned<'_>, scores: &mut Scores, out: &mut Outcome) {
    ui.label(RichText::new("Takes").strong());
    if owned.takes.is_empty() {
        let kind = kind(owned.owner);
        ui.weak(format!("No Takes yet: Run the {kind} to make one"));
    }
    for take in owned.takes.iter().rev() {
        // Nobody is seen in a Cue's.
        let source = owned.owner.shot().map(|shot| DriftSource::Take {
            shot,
            take: take.id,
        });
        let name = format!("Take {}", take.id);
        ui.horizontal(|ui| {
            ui.label(&name);
            if owned.selected_take == Some(take.id) {
                ui.label(RichText::new("Selected").strong());
            } else {
                let select = ui.small_button("Select");
                let name = format!("Select Take {}", take.id);
                select.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if select.clicked() {
                    out.edits.push(Edit::SelectTake(take.id));
                }
            }
            if action(ui, "Play", &format!("Play {name}")).clicked() {
                out.play = Some(take.id);
            }
            if let Some(source) = source {
                scores.menu(ui, project, source, &name);
            }
        });
        if let Some(source) = source {
            let shown = scores.show(ui, project, source, &name);
            out.scores = std::mem::take(&mut out.scores).or(shown);
        }
        terms::of_take(ui, project, take);
    }
}

/// The Endpoints that serve each Capability, as the engine listed them.
pub(crate) type Endpoints = BTreeMap<Capability, Vec<EndpointDescriptor>>;

/// What the panel is drawn from, besides the project itself.
#[derive(Clone, Copy)]
pub(crate) struct Shown<'a> {
    pub(crate) types: &'a [NodeTypeDescriptor],
    /// What compile last said of the selected graph.
    pub(crate) compiled: Option<&'a Compiled>,
    /// What a Node of it may be pinned to, as last asked.
    pub(crate) choices: Option<&'a Choices>,
    /// Where the Set Viewport is in the selected Shot's own time.
    pub(crate) playhead: Rational,
    pub(crate) project: ProjectId,
    /// Who changes of the selected Shot's Set are for.
    pub(crate) scope: Option<SetHolder>,
}

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct InspectorPanel {
    drafts: Drafts,
    /// The angles that were typed last of something in a Set.
    angles: Option<set_item::Angles>,
    /// Small pictures of the rendered passes of a Render Set Node.
    pub(crate) passes: passes::PassPictures,
}

impl InspectorPanel {
    /// Draws the panel for the selected Node of `project`.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selection: Selection,
        shown: Shown<'_>,
        scores: &mut Scores,
        (pictures, viewport): (&mut Pictures<'_>, &mut Viewport),
    ) -> Outcome {
        let mut out = Outcome::default();
        let clip = selection.clip_in(project);
        match selection.owned_in(project) {
            _ if let Some(asset) = selection.asset_in(project) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.three_d_asset(ui, asset, shown, pictures, &mut out);
                });
            }
            Some(owned) => {
                let node = selection.node().and_then(|node| owned.graph.node(node));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(node) = node {
                        self.node(ui, project, (owned, node), shown, viewport, &mut out);
                        ui.separator();
                    }
                    if let Selection::InSet { shot, part } = selection {
                        self.in_set(ui, project, (shot, part), shown, &mut out);
                        ui.separator();
                        if let Some(asset) = set_parts::asset_of(project, shot, part) {
                            self.three_d_asset(ui, asset, shown, pictures, &mut out);
                            ui.separator();
                        }
                    }
                    takes(ui, project, owned, scores, &mut out);
                });
            }
            None => match clip {
                Some(clip) => {
                    egui::ScrollArea::vertical()
                        .show(ui, |ui| self.clip(ui, project, clip, &mut out));
                }
                None if let Some(track) = selection.track_in(project) => {
                    egui::ScrollArea::vertical()
                        .show(ui, |ui| self.track(ui, project, track, &mut out));
                }
                None => {
                    ui.centered_and_justified(|ui| ui.heading(Panel::Inspector.empty_heading()));
                }
            },
        }
        self.drafts.settle(ui);
        out
    }

    fn node(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        (owned, node): (Owned<'_>, &Node),
        shown: Shown<'_>,
        viewport: &mut Viewport,
        out: &mut Outcome,
    ) {
        let choices = shown.choices.filter(|choices| choices.node == node.id);
        let declared = shown.types.iter().find(|t| t.id == node.node_type);
        ui.label(
            RichText::new(format!(
                "{} (Node {})",
                type_title(&node.node_type),
                node.id
            ))
            .strong(),
        );
        let Some(declared) = declared else {
            ui.weak("This Node type is not registered");
            self.output(ui, node, out);
            return;
        };
        let of_inputs = |name: &String| declared.inputs.iter().any(|p| p.params.contains(name));
        for (name, default) in &declared.params {
            if of_inputs(name) {
                continue;
            }
            let control = ControlKind::of_strength_param(name);
            if control.is_some_and(|kind| !is_fed(owned.graph, node.id, kind.input())) {
                continue;
            }
            if name == CAMERA_FIT_PARAM && !is_fed(owned.graph, node.id, CAMERA) {
                continue;
            }
            let range = declared.ranges.get(name);
            self.param(
                ui,
                project,
                node,
                (name.as_str(), default, range),
                shown,
                out,
            );
            if name == CAMERA_FIT_PARAM
                && let Some(routed) = shown.compiled.and_then(|c| c.node(node.id))
            {
                camera::taken(ui, routed);
            }
            if name == RESOLUTION_PARAM {
                made_at(ui, node.id, shown.compiled);
            }
            if control.is_some() {
                steers_at(ui, node.id, name, shown.compiled);
            }
            let value = node.params.get(name).unwrap_or(default);
            if declared
                .capability
                .is_some_and(Capability::leaves_length_open)
                && name == DURATION_PARAM
                && *value == ParamValue::Rational(Rational::ZERO)
            {
                aside(ui, "0 s: the Model decides how long it is");
            }
        }
        self.inputs(ui, project, owned.graph, (node, declared), shown, out);
        if declared.reads_set && owned.set.is_none() {
            aside(ui, "A Cue has no Set, and so no virtual camera");
        }
        if declared.reads_set
            && let Some(set) = owned.set
        {
            let (path, rate) = (&set.camera, project.edit_rate);
            match camera::numbers(ui, &mut self.drafts, path, shown.playhead, rate) {
                Some(Ok(edit)) => out.camera = Some(edit),
                Some(Err(why)) => out.refused = Some(why),
                None => {}
            }
        }
        ui.separator();
        self.output(ui, node, out);
        if declared.renders_set()
            && let Some(compiled) = shown.compiled
            && let Some(dag_node) = compiled.node(node.id)
        {
            let cached = compiled.cached_outputs(node.id);
            self.passes
                .show(ui, owned.owner, node.id, dag_node.key, cached, viewport);
        }
        if declared.capability.is_some() {
            if ui.button("Re-roll").clicked() {
                out.edits.push(Edit::Reroll(node.id));
            }
            ui.separator();
            routing::show(ui, project, node, shown.compiled, choices, out);
        }
    }

    fn output(&mut self, ui: &mut Ui, node: &Node, out: &mut Outcome) {
        let mut output = node.output;
        if ui.checkbox(&mut output, "Output Node").changed() {
            out.edits.push(Edit::SetOutput {
                node: node.id,
                output,
            });
        }
    }

    fn param(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        node: &Node,
        (name, default, range): (&str, &ParamValue, Option<&ParamRange>),
        shown: Shown<'_>,
        out: &mut Outcome,
    ) {
        let choices = shown.choices.filter(|choices| choices.node == node.id);
        let set = node.params.get(name);
        let value = set.unwrap_or(default);
        let mut change = None;
        ui.horizontal(|ui| {
            ui.label(name);
            if let Some(range) = range {
                ui.weak(range.to_string());
            }
            if set.is_some() {
                let reset = ui
                    .small_button("Reset")
                    .on_hover_text("Back to the default");
                let label = format!("Reset {name}");
                reset.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.clone()));
                if reset.clicked() {
                    change = Some(None);
                }
            }
        });
        let label = format!("Param {name}");
        match value {
            ParamValue::Bool(on) => {
                let mut on = *on;
                if ui.checkbox(&mut on, name).changed() {
                    change = Some(Some(ParamValue::Bool(on)));
                }
            }
            ParamValue::Asset(asset) => {
                if let Some(chosen) = asset_menu(ui, node.id, name, &label, *asset, &project.assets)
                {
                    change = Some(Some(ParamValue::Asset(chosen)));
                }
            }
            ParamValue::Resolution(current) => {
                let picked = routing::resolution_menu(ui, node.id, name, &label, *current, choices);
                change = picked.map(Some).or(change);
            }
            ParamValue::CameraFit(current) => {
                let named = |fit| format!("Camera fit {fit}");
                let picked = menu_of(ui, node.id, name, &label, *current, &CameraFit::ALL, named);
                change = picked.map(ParamValue::CameraFit).map(Some).or(change);
            }
            ParamValue::ThreeDKind(current) => {
                let named = |kind| format!("Make a {kind}");
                let picked = menu_of(ui, node.id, name, &label, *current, &ThreeDKind::ALL, named);
                change = picked.map(ParamValue::ThreeDKind).map(Some).or(change);
            }
            ParamValue::Characters(cast) => {
                let routed = shown.compiled.and_then(|c| c.node(node.id));
                let asked = cast::show(ui, project, cast, routed);
                out.characters = asked.panel.or(out.characters);
                let cast = asked.set.map(ParamValue::Characters);
                change = cast.map(Some).or(change);
            }
            ParamValue::Voice(choice) => {
                let compiled = shown.compiled;
                let asked = voice::show(ui, project, node.id, &label, *choice, compiled);
                out.characters = asked.panel.or(out.characters);
                let picked = asked.picked.map(|choice| ParamValue::Voice(Some(choice)));
                change = picked.map(Some).or(change);
            }
            ParamValue::Text(text) => {
                let id = ui.make_persistent_id(("param", node.id, name));
                if let Some(typed) = self.drafts.text_box(ui, id, &label, text, Entry::Prose) {
                    change = Some(Some(ParamValue::Text(typed)));
                }
            }
            ParamValue::Place(place) => {
                let salt = (node.id, name);
                match self.place(ui, salt, &label, *place, range) {
                    Some(Ok(place)) => change = Some(Some(ParamValue::Place(place))),
                    Some(Err(why)) => out.refused = Some(format!("{name}: {why}")),
                    None => {}
                }
            }
            scalar => {
                let id = ui.make_persistent_id(("param", node.id, name));
                let shown = format_param(scalar);
                if let Some(typed) = self.drafts.text_box(ui, id, &label, &shown, Entry::Value) {
                    match parse_param(scalar.kind(), &typed) {
                        Ok(parsed) => match range.filter(|range| !range.holds(&parsed)) {
                            Some(range) => out.refused = Some(format!("{name} is {range}.")),
                            None => change = Some(Some(parsed)),
                        },
                        Err(why) => out.refused = Some(format!("{name}: {why}")),
                    }
                }
            }
        }
        if let Some(note) = range.and_then(|range| range.zero_note(value)) {
            aside(ui, note);
            worked_out(ui, (node.id, name), value, range, shown.compiled);
        }
        if let Some(value) = change {
            out.edits.push(Edit::SetParam {
                node: node.id,
                name: name.to_owned(),
                value,
            });
        }
    }
}

/// The size the Node's Job makes now, which `auto` leaves open.
fn made_at(ui: &mut Ui, node: NodeId, compiled: Option<&Compiled>) {
    let routed = compiled.and_then(|compiled| compiled.node(node));
    if let Some(size) = routed.and_then(|routed| routed.params.get(FRAME_SIZE_PARAM)) {
        aside(ui, format!("Made at {} now", format_param(size)));
    }
}

/// What the param `name` of `node` is now, if its `value` leaves that to compile.
fn worked_out(
    ui: &mut Ui,
    (node, name): (NodeId, &str),
    value: &ParamValue,
    range: Option<&ParamRange>,
    compiled: Option<&Compiled>,
) {
    let compiled = compiled.and_then(|compiled| compiled.node(node));
    let now = compiled.and_then(|compiled| compiled.params.get(name));
    if let Some((now, range)) = now.zip(range)
        && now != value
    {
        aside(ui, format!("{} {} now", format_param(now), range.unit));
    }
}

/// The input that a camera is wired into.
const CAMERA: &str = "camera";

/// Whether something is connected to the input `port` of `node`.
fn is_fed(graph: &NodeGraph, node: NodeId, port: &str) -> bool {
    let mut connections = graph.connections.iter();
    connections.any(|c| c.to.node == node && c.to.port == port)
}

/// How strongly the Endpoint chosen is asked to follow a Control Map, by the
/// param `name` as compile resolved it.
fn steers_at(ui: &mut Ui, node: NodeId, name: &str, compiled: Option<&Compiled>) {
    let Some(routed) = compiled.and_then(|compiled| compiled.node(node)) else {
        return;
    };
    let said = match routed.params.get(name) {
        Some(strength) => format!("Sent as {} now", format_param(strength)),
        None => "The Endpoint has no setting for it".to_owned(),
    };
    aside(ui, said);
}

/// The menu of `all` that the param `param` can be, returning the one picked. A
/// screen reader says what each does as `named` has it.
fn menu_of<T: Copy + PartialEq + ToString>(
    ui: &mut Ui,
    node: NodeId,
    param: &str,
    label: &str,
    current: T,
    all: &[T],
    named: impl Fn(String) -> String,
) -> Option<T> {
    let mut picked = None;
    let menu = egui::ComboBox::from_id_salt(("menu", node, param))
        .selected_text(current.to_string())
        .show_ui(ui, |ui| {
            for &each in all {
                let item = ui.selectable_label(each == current, each.to_string());
                let name = named(each.to_string());
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if item.clicked() && each != current {
                    picked = Some(each);
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    picked
}

/// The menu of the project's Assets, returning the one picked.
fn asset_menu(
    ui: &mut Ui,
    node: NodeId,
    param: &str,
    label: &str,
    current: AssetId,
    assets: &[Asset],
) -> Option<AssetId> {
    let shown = assets
        .iter()
        .find(|asset| asset.id == current)
        .map_or("No Asset", |asset| asset.name.as_str())
        .to_owned();
    let mut picked = None;
    let menu = egui::ComboBox::from_id_salt(("asset", node, param))
        .selected_text(shown)
        .show_ui(ui, |ui| {
            if assets.is_empty() {
                ui.weak("The project has no Assets");
            }
            for asset in assets {
                let item = ui.selectable_label(asset.id == current, &asset.name);
                let name = format!("Asset {}", asset.name);
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if item.clicked() && asset.id != current {
                    picked = Some(asset.id);
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    picked
}

/// A param's value as it is written in its box.
pub(crate) fn format_param(value: &ParamValue) -> String {
    match value {
        ParamValue::Text(text) => text.clone(),
        ParamValue::Integer(n) => n.to_string(),
        ParamValue::Bool(on) => on.to_string(),
        ParamValue::Rational(r) if r.den() == 1 => r.num().to_string(),
        ParamValue::Rational(r) => format!("{}/{}", r.num(), r.den()),
        ParamValue::FrameSize(format) => format!("{}×{}", format.width(), format.height()),
        ParamValue::Resolution(choice) => choice.to_string(),
        ParamValue::EditRate(rate) if rate.den() == 1 => rate.num().to_string(),
        ParamValue::EditRate(rate) => format!("{}/{}", rate.num(), rate.den()),
        ParamValue::Asset(asset) => asset.to_string(),
        ParamValue::CameraFit(fit) => fit.to_string(),
        ParamValue::ThreeDKind(kind) => kind.to_string(),
        ParamValue::Characters(characters) => {
            let ids: Vec<String> = characters.iter().map(ToString::to_string).collect();
            ids.join(", ")
        }
        ParamValue::Voice(choice) => match choice {
            Some(VoiceChoice::Voice(id)) => format!("Voice {id}"),
            Some(VoiceChoice::Character(id)) => format!("Character {id}"),
            None => "nobody".to_owned(),
        },
        ParamValue::Strength(strength) => strength.to_string(),
        ParamValue::Number(number) => number.value().to_string(),
        ParamValue::Place(place) => {
            let seconds = format_param(&ParamValue::Rational(place.seconds()));
            match place {
                Place::At(_) => seconds,
                Place::After(_) => format!("after {seconds}"),
            }
        }
    }
}

fn strength(text: &str) -> Option<Strength> {
    if text.eq_ignore_ascii_case("auto") {
        return Some(Strength::Auto);
    }
    Share::new(text.parse().ok()?).map(Strength::Share)
}

/// What the user wrote in a param's box, as a value of `kind`, or why not.
pub(crate) fn parse_param(kind: ParamKind, written: &str) -> Result<ParamValue, String> {
    let text = written.trim();
    match kind {
        ParamKind::Text => Ok(ParamValue::Text(written.to_owned())),
        ParamKind::Integer => text
            .parse()
            .map(ParamValue::Integer)
            .map_err(|_| format!("“{text}” is not a whole number.")),
        ParamKind::Bool => match text {
            "true" => Ok(ParamValue::Bool(true)),
            "false" => Ok(ParamValue::Bool(false)),
            _ => Err(format!("“{text}” is not true or false.")),
        },
        ParamKind::Rational => rational(text)
            .map(ParamValue::Rational)
            .ok_or_else(|| format!("“{text}” is not a number: write it like 2, 5/2 or 2.5.")),
        ParamKind::FrameSize => {
            let size = text
                .split_once(['×', 'x', 'X'])
                .and_then(|(width, height)| {
                    Format::new(width.trim().parse().ok()?, height.trim().parse().ok()?).ok()
                });
            size.map(ParamValue::FrameSize)
                .ok_or_else(|| format!("“{text}” is not a frame size: write it like 1920×1080."))
        }
        ParamKind::Resolution => resolution(text)
            .map(ParamValue::Resolution)
            .ok_or_else(|| format!("“{text}” is not a resolution: write it like auto or 720p.")),
        ParamKind::EditRate => {
            let (num, den) = text.split_once('/').unwrap_or((text, "1"));
            let rate = EditRate::new(
                num.trim().parse().ok().unwrap_or(0),
                den.trim().parse().ok().unwrap_or(0),
            );
            rate.map(ParamValue::EditRate).map_err(|_| {
                format!("“{text}” is not an Edit Rate: write it like 24 or 24000/1001.")
            })
        }
        ParamKind::Asset => Err("An Asset is picked from the project's Assets.".to_owned()),
        ParamKind::Voice => Err("Whoever speaks is picked from the project's Voices.".to_owned()),
        ParamKind::CameraFit => CameraFit::ALL
            .into_iter()
            .find(|fit| text.eq_ignore_ascii_case(&fit.to_string()))
            .map(ParamValue::CameraFit)
            .ok_or_else(|| format!("“{text}” is not a camera fit: write any or exact.")),
        ParamKind::ThreeDKind => ThreeDKind::ALL
            .into_iter()
            .find(|kind| text.eq_ignore_ascii_case(&kind.to_string()))
            .map(ParamValue::ThreeDKind)
            .ok_or_else(|| format!("“{text}” is no kind of 3D media: write mesh or splat.")),
        ParamKind::Characters => {
            let ids = text.split(',').map(str::trim).filter(|id| !id.is_empty());
            let ids: Result<_, _> = ids.map(|id| id.parse().map(CharacterId)).collect();
            ids.map(ParamValue::Characters)
                .map_err(|_| format!("“{text}” names no Characters: write their ids like 1, 2."))
        }
        ParamKind::Strength => strength(text)
            .map(ParamValue::Strength)
            .ok_or_else(|| format!("“{text}” is not a strength: write auto, or 0 to 1.")),
        ParamKind::Number => (text.parse().ok())
            .and_then(Millionths::new)
            .map(ParamValue::Number)
            .ok_or_else(|| format!("“{text}” is not a number: write it like 0.4.")),
        ParamKind::Place => {
            let after = text.strip_prefix("after").map(str::trim);
            let place = rational(after.unwrap_or(text)).map(|seconds| match after {
                Some(_) => Place::After(seconds),
                None => Place::At(seconds),
            });
            place
                .map(ParamValue::Place)
                .ok_or_else(|| format!("“{text}” is not a place: write it like 2.5, or after 0.5."))
        }
    }
}

/// `auto`, or `720p` with or without its p.
fn resolution(text: &str) -> Option<ResolutionChoice> {
    if text.eq_ignore_ascii_case("auto") {
        return Some(ResolutionChoice::Auto);
    }
    let short_side = text.strip_suffix(['p', 'P']).unwrap_or(text);
    Resolution::new(short_side.parse().ok()?).map(ResolutionChoice::Named)
}

/// `2`, `5/2` or `2.5` as an exact number.
pub(crate) fn rational(text: &str) -> Option<Rational> {
    if let Some((num, den)) = text.split_once('/') {
        return Rational::new(num.trim().parse().ok()?, den.trim().parse().ok()?).ok();
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !text.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    // Nine digits keep the denominator within what a rational holds.
    if fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let den = 10_u32.pow(fraction.len() as u32);
    let negative = whole.starts_with('-');
    let whole: i64 = if whole.is_empty() || whole == "-" {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction: i64 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let num = whole
        .checked_mul(i64::from(den))?
        .checked_add(if negative { -fraction } else { fraction })?;
    Rational::new(num, den).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rational_of(text: &str) -> Option<(i64, u32)> {
        match parse_param(ParamKind::Rational, text) {
            Ok(ParamValue::Rational(r)) => Some((r.num(), r.den())),
            _ => None,
        }
    }

    #[test]
    fn a_rational_is_written_whole_as_a_fraction_or_as_a_decimal() {
        assert_eq!(rational_of("4"), Some((4, 1)));
        assert_eq!(rational_of(" 7/2 "), Some((7, 2)));
        assert_eq!(rational_of("2.5"), Some((5, 2)));
        assert_eq!(rational_of("0.125"), Some((1, 8)));
        assert_eq!(rational_of("-1.5"), Some((-3, 2)));
        assert_eq!(rational_of("-0.5"), Some((-1, 2)));
        assert_eq!(rational_of(".5"), Some((1, 2)));
    }

    #[test]
    fn a_rational_that_is_not_one_is_refused_with_how_to_write_it() {
        for written in ["soon", "", "1/0", "1/", "2.5.1", "1.2345678901", "1e3"] {
            let refused = parse_param(ParamKind::Rational, written);
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|why| why.contains("is not a number")),
                "{written:?}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_frame_size_is_width_by_height() {
        let size = |w, h| Ok(ParamValue::FrameSize(Format::new(w, h).unwrap()));
        assert_eq!(
            parse_param(ParamKind::FrameSize, "1920×1080"),
            size(1920, 1080)
        );
        assert_eq!(
            parse_param(ParamKind::FrameSize, "1080x1920"),
            size(1080, 1920)
        );
        for written in ["1920", "0x10", "ax2", "1920×"] {
            assert!(
                parse_param(ParamKind::FrameSize, written).is_err(),
                "{written}"
            );
        }
    }

    #[test]
    fn a_resolution_is_auto_or_the_shorter_side() {
        let choice = |choice| Ok(ParamValue::Resolution(choice));
        let hd = ResolutionChoice::Named(Resolution::new(720).unwrap());
        assert_eq!(
            parse_param(ParamKind::Resolution, " Auto "),
            choice(ResolutionChoice::Auto)
        );
        assert_eq!(parse_param(ParamKind::Resolution, "720p"), choice(hd));
        assert_eq!(parse_param(ParamKind::Resolution, "720"), choice(hd));
        for written in ["", "p", "0p", "hd", "720i"] {
            assert!(
                parse_param(ParamKind::Resolution, written).is_err(),
                "{written}"
            );
        }
    }

    #[test]
    fn an_edit_rate_is_frames_per_second_or_a_fraction() {
        let rate = |n, d| Ok(ParamValue::EditRate(EditRate::new(n, d).unwrap()));
        assert_eq!(parse_param(ParamKind::EditRate, "24"), rate(24, 1));
        assert_eq!(
            parse_param(ParamKind::EditRate, "24000/1001"),
            rate(24000, 1001)
        );
        for written in ["0", "24/0", "fast", ""] {
            assert!(
                parse_param(ParamKind::EditRate, written).is_err(),
                "{written}"
            );
        }
    }

    #[test]
    fn whole_numbers_and_flags_are_read_strictly() {
        assert_eq!(
            parse_param(ParamKind::Integer, " -3 "),
            Ok(ParamValue::Integer(-3))
        );
        assert!(parse_param(ParamKind::Integer, "3.5").is_err());
        assert_eq!(
            parse_param(ParamKind::Bool, "true"),
            Ok(ParamValue::Bool(true))
        );
        assert!(parse_param(ParamKind::Bool, "yes").is_err());
    }

    #[test]
    fn text_is_kept_exactly_as_typed() {
        assert_eq!(
            parse_param(ParamKind::Text, "  a\nb "),
            Ok(ParamValue::Text("  a\nb ".to_owned()))
        );
    }

    #[test]
    fn what_a_box_shows_reads_back_as_the_same_value() {
        let values = [
            ParamValue::Integer(-7),
            ParamValue::Bool(false),
            ParamValue::Rational(Rational::new(7, 2).unwrap()),
            ParamValue::Rational(Rational::whole(4)),
            ParamValue::FrameSize(Format::new(1080, 1920).unwrap()),
            ParamValue::Resolution(ResolutionChoice::Auto),
            ParamValue::Resolution(ResolutionChoice::Named(Resolution::new(720).unwrap())),
            ParamValue::EditRate(EditRate::new(24000, 1001).unwrap()),
            ParamValue::EditRate(EditRate::new(24, 1).unwrap()),
            ParamValue::Place(Place::At(Rational::new(5, 2).unwrap())),
            ParamValue::Place(Place::After(Rational::new(-1, 2).unwrap())),
        ];
        for value in values {
            let written = format_param(&value);
            assert_eq!(parse_param(value.kind(), &written), Ok(value), "{written}");
        }
    }
}
