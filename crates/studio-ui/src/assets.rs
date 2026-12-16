//! The Assets panel: every Asset the project holds, with what the probe found
//! of it, and the way to bring more in. It draws the project's Assets and
//! hands back what the user asked for; it sends nothing itself.
//!
//! An Asset row can be dragged out of the panel. The payload is private to
//! this module: a panel that takes Assets asks [`drop_target`] for the one
//! let go over it.

use egui::{Align, Layout, RichText, Sense, Ui, UiBuilder, vec2};
use studio_core::{
    Asset, AssetId, MediaKind, MediaSpec, NodeTypeDescriptor, NodeTypeId, ParamValue, Project,
    Rational,
};

use crate::Panel;

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// The user asked to pick files to import.
    pub(crate) import: bool,
}

/// What a dragged Asset row carries.
#[derive(Debug, Clone, Copy)]
struct DraggedAsset(AssetId);

/// Draws the project's Assets.
pub(crate) fn show(ui: &mut Ui, project: &Project) -> Outcome {
    let mut out = Outcome::default();
    ui.horizontal(|ui| {
        if ui.button("Import…").clicked() {
            out.import = true;
        }
        ui.weak("or drop files on the window");
    });
    ui.separator();
    if project.assets.is_empty() {
        ui.centered_and_justified(|ui| ui.heading(Panel::Assets.empty_heading()));
        return out;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            for asset in &project.assets {
                row(ui, asset);
            }
        });
    out
}

/// One Asset: its name, kind, size, duration and frame rate. Dragging it
/// carries the Asset.
fn row(ui: &mut Ui, asset: &Asset) {
    let height = ui.spacing().interact_size.y + 6.0;
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("asset", asset.id)),
        Sense::click_and_drag(),
    );
    response.dnd_set_drag_payload(DraggedAsset(asset.id));
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 2.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    // A label that can be selected takes the press that would drag the row.
    inner.style_mut().interaction.selectable_labels = false;
    inner.label(RichText::new(&asset.name).strong());
    inner.weak(kind_text(asset.kind()));
    let (width, height) = asset.spec.size();
    inner.label(size_text(width, height));
    if let MediaSpec::Video(video) = &asset.spec {
        inner.label(duration_text(video.duration));
        inner.label(frame_rate_text(video.frame_rate));
    }
    response.on_hover_text("Drag into the Node Graph or onto a Track");
}

/// The Asset let go over `area` this frame, if one was. While one is being
/// dragged over it, `area` is outlined.
pub(crate) fn drop_target(ui: &Ui, area: egui::Rect) -> Option<AssetId> {
    let ctx = ui.ctx();
    let dragged = egui::DragAndDrop::payload::<DraggedAsset>(ctx)?;
    let over = ctx
        .input(|input| input.pointer.latest_pos())
        .is_some_and(|at| area.contains(at));
    if !over {
        return None;
    }
    if ctx.input(|input| input.pointer.any_released()) {
        egui::DragAndDrop::clear_payload(ctx);
        return Some(dragged.0);
    }
    ui.painter().rect_stroke(
        area,
        2.0,
        ui.visuals().selection.stroke,
        egui::StrokeKind::Inside,
    );
    None
}

/// How an Asset is added to a Node Graph: a Node type with no inputs and one
/// Asset param, and the name of that param. Asking the registered types
/// rather than naming one keeps the panel apart from the Node types the
/// engine happens to have.
pub(crate) fn source_type(types: &[NodeTypeDescriptor]) -> Option<(NodeTypeId, String)> {
    types.iter().find_map(|node_type| {
        let mut assets = node_type
            .params
            .iter()
            .filter(|(_, default)| matches!(default, ParamValue::Asset(_)));
        let (name, _) = assets.next()?;
        (node_type.inputs.is_empty() && assets.next().is_none())
            .then(|| (node_type.id.clone(), name.clone()))
    })
}

fn kind_text(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "Video",
        MediaKind::Image => "Image",
    }
}

fn size_text(width: u32, height: u32) -> String {
    format!("{width} × {height}")
}

/// Seconds, to the hundredth.
fn duration_text(duration: Rational) -> String {
    format!("{:.2} s", value(duration))
}

/// Frames per second: whole when it is, else to the hundredth, as
/// 30000/1001 is 29.97.
fn frame_rate_text(rate: Rational) -> String {
    if rate.den() == 1 {
        format!("{} fps", rate.num())
    } else {
        format!("{:.2} fps", value(rate))
    }
}

fn value(rational: Rational) -> f64 {
    rational.num() as f64 / f64::from(rational.den())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rational(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    #[test]
    fn a_frame_rate_that_is_whole_is_written_whole() {
        assert_eq!(frame_rate_text(rational(24, 1)), "24 fps");
        assert_eq!(frame_rate_text(rational(60, 1)), "60 fps");
    }

    #[test]
    fn a_fractional_frame_rate_is_written_to_the_hundredth() {
        assert_eq!(frame_rate_text(rational(30000, 1001)), "29.97 fps");
        assert_eq!(frame_rate_text(rational(24000, 1001)), "23.98 fps");
    }

    #[test]
    fn a_duration_is_written_in_seconds_to_the_hundredth() {
        assert_eq!(duration_text(rational(1001, 1000)), "1.00 s");
        assert_eq!(duration_text(rational(5, 2)), "2.50 s");
    }
}
