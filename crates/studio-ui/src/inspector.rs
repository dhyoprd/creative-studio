//! The Inspector: the selected Node's params, whether it is an Output Node,
//! the Endpoint it is pinned to and, for a generation Node, a re-roll; and
//! the selected Shot's Takes, of which it selects one. It
//! draws what the project holds and hands back what the user asked for as
//! [`Edit`]s; it sends nothing itself and holds no project data.
//!
//! A box being typed into keeps its text here until it lets go, and only then
//! asks for the change, so that one edit is one undo step.

use std::collections::BTreeMap;

use egui::{Id, RichText, Role, TextEdit, Ui, WidgetInfo};
use studio_core::api::Command;
use studio_core::{
    Asset, AssetId, Capability, Clip, ClipId, ClipSource, EditRate, EndpointDescriptor, EndpointId,
    Format, Node, NodeId, NodeTypeDescriptor, ParamKind, ParamValue, Project, ProjectId, Rational,
    Shot, ShotId, TakeId,
};

use crate::compiled::dollars;
use crate::node_graph::type_title;
use crate::selection::Selection;
use crate::{Panel, timecode, timeline};

/// A change the user made to the selected Node, or to the Shot's selected
/// Take.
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
    Reroll(NodeId),
    /// Makes this Take the one the Shot's Clips follow.
    SelectTake(TakeId),
}

impl Edit {
    /// The API command that makes this change to `shot` of `project`.
    pub(crate) fn command(self, project: ProjectId, shot: ShotId) -> Command {
        match self {
            Edit::SetParam { node, name, value } => Command::SetParam {
                project,
                shot,
                node,
                name,
                value,
            },
            Edit::SetOutput { node, output } => Command::SetOutputNode {
                project,
                shot,
                node,
                output,
            },
            Edit::Pin { node, endpoint } => Command::PinEndpoint {
                project,
                shot,
                node,
                endpoint,
            },
            Edit::Reroll(node) => Command::Reroll {
                project,
                shot,
                node,
            },
            Edit::SelectTake(take) => Command::SelectTake {
                project,
                shot,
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
    /// Why something the user typed was refused before it was ever sent.
    pub(crate) refused: Option<String>,
}

/// The Shot's Takes, newest first, with the selected one marked and a button
/// to select each of the others.
fn takes(ui: &mut Ui, shot: &Shot, out: &mut Outcome) {
    ui.label(RichText::new("Takes").strong());
    if shot.takes.is_empty() {
        ui.weak("No Takes yet: Run the Shot to make one");
    }
    for take in shot.takes.iter().rev() {
        ui.horizontal(|ui| {
            ui.label(format!("Take {}", take.id));
            if shot.selected_take == Some(take.id) {
                ui.label(RichText::new("Selected").strong());
            } else {
                let select = ui.small_button("Select");
                let name = format!("Select Take {}", take.id);
                select.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                if select.clicked() {
                    out.edits.push(Edit::SelectTake(take.id));
                }
            }
        });
    }
}

/// The Endpoints that serve each Capability, as the engine listed them.
pub(crate) type Endpoints = BTreeMap<Capability, Vec<EndpointDescriptor>>;

/// What is typed into a box that has not yet let go.
#[derive(Debug)]
struct Draft {
    id: Id,
    text: String,
}

/// The panel's own state: what it is in the middle of, never project data.
#[derive(Debug, Default)]
pub(crate) struct InspectorPanel {
    draft: Option<Draft>,
}

/// How a box takes its text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// Free text, over several lines.
    Prose,
    /// A short value, all of which is selected when the box is entered so
    /// that typing replaces it.
    Value,
}

impl InspectorPanel {
    /// Draws the panel for the selected Node of `project`.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selection: Selection,
        types: &[NodeTypeDescriptor],
        endpoints: &Endpoints,
    ) -> Outcome {
        let mut out = Outcome::default();
        let clip = match selection {
            Selection::Clip(clip) => project.timeline.clip(clip).map(|(_, clip)| clip),
            _ => None,
        };
        let shot = selection
            .shot()
            .and_then(|shot| project.storyboard.shot(shot));
        let selected = shot
            .zip(selection.node())
            .and_then(|(shot, node)| shot.graph.node(node));
        match shot {
            None if clip.is_some() => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(clip) = clip {
                        self.clip(ui, project, clip, &mut out);
                    }
                });
            }
            Some(shot) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(node) = selected {
                        self.node(ui, project, node, types, endpoints, &mut out);
                        ui.separator();
                    }
                    takes(ui, shot, &mut out);
                });
            }
            None => {
                ui.centered_and_justified(|ui| ui.heading(Panel::Inspector.empty_heading()));
            }
        }
        // A box that is no longer drawn, or has let go, keeps nothing.
        if let Some(draft) = &self.draft
            && !ui.memory(|memory| memory.has_focus(draft.id))
        {
            self.draft = None;
        }
        out
    }

    fn node(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        node: &Node,
        types: &[NodeTypeDescriptor],
        endpoints: &Endpoints,
        out: &mut Outcome,
    ) {
        let declared = types.iter().find(|t| t.id == node.node_type);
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
        for (name, default) in &declared.params {
            self.param(ui, project, node, name, default, out);
        }
        ui.separator();
        self.output(ui, node, out);
        if let Some(capability) = declared.capability {
            self.pin(
                ui,
                node,
                endpoints.get(&capability).map_or(&[], Vec::as_slice),
                out,
            );
            if ui.button("Re-roll").clicked() {
                out.edits.push(Edit::Reroll(node.id));
            }
        }
    }

    /// The selected Clip: where it starts, what stretch of its source it
    /// shows and, for a Shot's, the Take it is pinned to.
    fn clip(&mut self, ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
        let shot = match clip.source {
            ClipSource::Shot { shot, pinned_take } => project
                .storyboard
                .shot(shot)
                .map(|shot| (shot, pinned_take)),
            ClipSource::Asset { .. } => None,
        };
        let name = match clip.source {
            ClipSource::Shot { .. } => shot.map(|(shot, _)| shot.name.clone()),
            ClipSource::Asset { asset } => project
                .assets
                .iter()
                .find(|a| a.id == asset)
                .map(|a| a.name.clone()),
        };
        let name = name.unwrap_or_default();
        ui.label(RichText::new(format!("Clip {} · {name}", clip.id)).strong());
        let start = self.time(ui, project, clip.id, "Start", clip.start, out);
        if let Some(start) = start {
            out.timeline.push(timeline::Edit::Move {
                clip: clip.id,
                track: None,
                start,
            });
        }
        let in_point = self.time(ui, project, clip.id, "In", clip.in_point, out);
        let out_point = self.time(ui, project, clip.id, "Out", clip.out_point, out);
        if in_point.is_some() || out_point.is_some() {
            out.timeline.push(timeline::Edit::Trim {
                clip: clip.id,
                in_point: in_point.unwrap_or(clip.in_point),
                out_point: out_point.unwrap_or(clip.out_point),
            });
        }
        if let Some((shot, pinned)) = shot {
            take_menu(ui, shot, clip.id, pinned, out);
        }
    }

    /// A box holding one of the Clip's times as timecode. Returns the time
    /// typed, once the box lets go, if it names another one.
    fn time(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        clip: ClipId,
        name: &str,
        current: Rational,
        out: &mut Outcome,
    ) -> Option<Rational> {
        ui.label(name);
        let id = ui.make_persistent_id(("clip", clip, name));
        let shown = timecode::format(current, project.edit_rate);
        let label = format!("Clip {}", name.to_lowercase());
        let typed = self.text_box(ui, id, &label, &shown, Entry::Value)?;
        let parsed = timecode::parse(&typed, project.edit_rate);
        if parsed.is_none() {
            out.refused = Some(format!(
                "{name}: “{}” is not a timecode: write it like 00:00:02:12.",
                typed.trim()
            ));
        }
        parsed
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

    /// The menu that pins the Node to one of the Endpoints that serve its
    /// Capability, or leaves Routing to choose.
    fn pin(&mut self, ui: &mut Ui, node: &Node, serving: &[EndpointDescriptor], out: &mut Outcome) {
        ui.horizontal(|ui| {
            ui.label("Endpoint");
            let shown = node
                .pin
                .as_ref()
                .map_or("Routed automatically".to_owned(), |pin| pin.0.clone());
            let menu = egui::ComboBox::from_id_salt(("pin", node.id))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    let automatic = ui.selectable_label(node.pin.is_none(), "Routed automatically");
                    if automatic.clicked() && node.pin.is_some() {
                        out.edits.push(Edit::Pin {
                            node: node.id,
                            endpoint: None,
                        });
                    }
                    for endpoint in serving {
                        let chosen = node.pin.as_ref() == Some(&endpoint.id);
                        let text = format!(
                            "{} · {} · {}",
                            endpoint.id,
                            if endpoint.local { "local" } else { "cloud" },
                            dollars(endpoint.est_cost_usd),
                        );
                        let item = ui.selectable_label(chosen, text);
                        let name = format!("Pin {}", endpoint.id);
                        item.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
                        if item.clicked() && !chosen {
                            out.edits.push(Edit::Pin {
                                node: node.id,
                                endpoint: Some(endpoint.id.clone()),
                            });
                        }
                    }
                });
            // Named without the Endpoint it shows, as a screen reader should say it.
            menu.response
                .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Pinned Endpoint"));
        });
    }

    fn param(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        node: &Node,
        name: &str,
        default: &ParamValue,
        out: &mut Outcome,
    ) {
        let set = node.params.get(name);
        let value = set.unwrap_or(default);
        let mut change = None;
        ui.horizontal(|ui| {
            ui.label(name);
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
            ParamValue::Text(text) => {
                let id = ui.make_persistent_id(("param", node.id, name));
                if let Some(typed) = self.text_box(ui, id, &label, text, Entry::Prose) {
                    change = Some(Some(ParamValue::Text(typed)));
                }
            }
            scalar => {
                let id = ui.make_persistent_id(("param", node.id, name));
                let shown = format_param(scalar);
                if let Some(typed) = self.text_box(ui, id, &label, &shown, Entry::Value) {
                    match parse_param(scalar.kind(), &typed) {
                        Ok(parsed) => change = Some(Some(parsed)),
                        Err(why) => out.refused = Some(format!("{name}: {why}")),
                    }
                }
            }
        }
        if let Some(value) = change {
            out.edits.push(Edit::SetParam {
                node: node.id,
                name: name.to_owned(),
                value,
            });
        }
    }

    /// A box showing `current` until it is typed into. What was typed is
    /// returned once the box lets go, if it differs from `current`.
    fn text_box(
        &mut self,
        ui: &mut Ui,
        id: Id,
        label: &str,
        current: &str,
        kind: Entry,
    ) -> Option<String> {
        let mut text = match &self.draft {
            Some(draft) if draft.id == id => draft.text.clone(),
            _ => current.to_owned(),
        };
        let edit = match kind {
            Entry::Prose => TextEdit::multiline(&mut text).desired_rows(3),
            Entry::Value => TextEdit::singleline(&mut text),
        };
        let response = ui.add(edit.id(id).desired_width(f32::INFINITY));
        let role = match kind {
            Entry::Prose => Role::MultilineTextInput,
            Entry::Value => Role::TextInput,
        };
        response.widget_info(|| WidgetInfo::labeled(role, true, label));
        if response.gained_focus() && kind == Entry::Value {
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
        if response.changed() {
            self.draft = Some(Draft { id, text });
            return None;
        }
        if response.lost_focus()
            && let Some(draft) = self.draft.take_if(|draft| draft.id == id)
        {
            return (draft.text != current).then_some(draft.text);
        }
        None
    }
}

/// The menu that pins a Clip to one of its Shot's Takes, or lets it follow
/// the selected one.
fn take_menu(ui: &mut Ui, shot: &Shot, clip: ClipId, pinned: Option<TakeId>, out: &mut Outcome) {
    const FOLLOWS: &str = "Follows the selected Take";
    ui.label("Take");
    let shown = pinned.map_or(FOLLOWS.to_owned(), |take| format!("Pinned to Take {take}"));
    let menu = egui::ComboBox::from_id_salt(("clip take", clip))
        .selected_text(shown)
        .show_ui(ui, |ui| {
            let takes = shot.takes.iter().rev().map(|take| Some(take.id));
            for take in std::iter::once(None).chain(takes) {
                let text = take.map_or(FOLLOWS.to_owned(), |take| format!("Pin to Take {take}"));
                let item = ui.selectable_label(take == pinned, &text);
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, text.clone()));
                if item.clicked() && take != pinned {
                    out.timeline.push(timeline::Edit::Pin { clip, take });
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Clip Take"));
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
        ParamValue::EditRate(rate) if rate.den() == 1 => rate.num().to_string(),
        ParamValue::EditRate(rate) => format!("{}/{}", rate.num(), rate.den()),
        ParamValue::Asset(asset) => asset.to_string(),
    }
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
    }
}

/// `2`, `5/2` or `2.5` as an exact number.
fn rational(text: &str) -> Option<Rational> {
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
            ParamValue::EditRate(EditRate::new(24000, 1001).unwrap()),
            ParamValue::EditRate(EditRate::new(24, 1).unwrap()),
        ];
        for value in values {
            let written = format_param(&value);
            assert_eq!(parse_param(value.kind(), &written), Ok(value), "{written}");
        }
    }
}
