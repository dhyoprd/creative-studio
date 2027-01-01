//! The Assets panel: every Asset the project holds, with what the probe found
//! of it, and the way to bring more in. It draws the project's Assets and
//! hands back what the user asked for; it sends nothing itself.
//!
//! An Asset row can be dragged out of the panel. The payload is private to
//! this module: a panel that takes Assets asks [`drop_target`] for the one
//! let go over it.

use egui::{
    Align, CursorIcon, DragAndDrop, Layout, RichText, Role, Sense, TextStyle, Ui, UiBuilder,
    WidgetInfo, vec2,
};
use studio_core::{
    Asset, AssetId, BoundingBox, DriftSource, MediaKind, MediaSpec, NodeTypeDescriptor, NodeTypeId,
    Project, Rational, SimpleShape, SplatSpec, VideoSound,
};
use studio_render::AssetPicture;

use crate::Panel;
use crate::drift::{self, Scores};
use crate::legible;
use crate::pictures::Pictures;
use crate::rows::{self, action};
use crate::selection::Selection;

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// The user asked to pick files to import.
    pub(crate) import: bool,
    /// The shape to add.
    pub(crate) shape: Option<SimpleShape>,
    /// The Asset to play.
    pub(crate) play: Option<AssetId>,
    pub(crate) select: Option<Selection>,
    /// What the user wants after looking at the scores.
    pub(crate) scores: drift::Outcome,
}

/// What a dragged Asset row carries.
#[derive(Debug, Clone, Copy)]
struct DraggedAsset(AssetId);

/// Draws the project's Assets.
pub(crate) fn show(
    ui: &mut Ui,
    project: &Project,
    selection: Selection,
    scores: &mut Scores,
    pictures: &mut Pictures<'_>,
) -> Outcome {
    let mut out = Outcome::default();
    ui.horizontal(|ui| {
        if ui.button("Import…").clicked() {
            out.import = true;
        }
        ui.menu_button("Add a shape", |ui| {
            for shape in SimpleShape::ALL {
                if ui.button(shape.to_string()).clicked() {
                    out.shape = Some(shape);
                }
            }
        })
        .response
        .on_hover_text("To block out a place with, before there is anything to put there");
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
                let source = DriftSource::Asset { asset: asset.id };
                if asset.kind().is_three_d() {
                    let is_selected =
                        matches!(selection, Selection::Asset { asset: it, .. } if it == asset.id);
                    if three_d_row(ui, asset, is_selected, pictures) {
                        let of = selection.owner();
                        out.select = Some(Selection::Asset {
                            asset: asset.id,
                            of,
                        });
                    }
                    continue;
                }
                row(ui, asset, |ui| {
                    let name = &asset.name;
                    let plays = matches!(asset.kind(), MediaKind::Video | MediaKind::Audio);
                    if plays && action(ui, "Play", &format!("Play {name}")).clicked() {
                        out.play = Some(asset.id);
                    }
                    if asset.kind().has_picture() {
                        scores.menu(ui, project, source, name);
                    }
                });
                let shown = scores.show(ui, project, source, &asset.name);
                out.scores = std::mem::take(&mut out.scores).or(shown);
            }
        });
    out
}

/// One Asset: its name and kind, and what its kind has of a size, duration,
/// frame rate, sample rate and channels, and `buttons` at its end. Dragging it
/// carries the Asset.
fn row(ui: &mut Ui, asset: &Asset, buttons: impl FnOnce(&mut Ui)) {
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
            .rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
    }
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 2.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    buttons(&mut inner);
    inner.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.shrink_clip_rect(ui.max_rect());
        // A label that can be selected takes the press that would drag the row.
        ui.style_mut().interaction.selectable_labels = false;
        ui.label(RichText::new(&asset.name).strong());
        facts(ui, asset);
    });
    response.on_hover_text(where_to(asset.kind()));
}

/// A mesh or a splat, with its picture. Dragging it carries the Asset. Returns whether
/// it was clicked.
fn three_d_row(ui: &mut Ui, asset: &Asset, is_selected: bool, pictures: &mut Pictures<'_>) -> bool {
    let id = ui.make_persistent_id(("asset", asset.id));
    let payload = Some(DraggedAsset(asset.id));
    let drawn = rows::row(ui, id, 2, is_selected, payload, |ui| {
        let side = ui.available_height();
        let (_, area) = ui.allocate_space(vec2(side, side));
        pictures.show(ui, area, asset, &AssetPicture::alone(asset));
        ui.vertical(|ui| {
            ui.style_mut().interaction.selectable_labels = false;
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new(&asset.name).strong());
            ui.style_mut().override_text_style = Some(TextStyle::Small);
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal(|ui| facts(ui, asset));
        });
    });
    let name = format!("{}, {}", asset.name, kind_text(asset.kind()));
    drawn
        .response
        .widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, name.clone()));
    let is_clicked = drawn.response.clicked();
    drawn.response.on_hover_text(where_to(asset.kind()));
    is_clicked
}

/// Where an Asset of a kind can be dragged.
fn where_to(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video | MediaKind::Image => "Drag into the Node Graph or onto a Track",
        MediaKind::Audio => "Drag into the Node Graph or onto an audio Track",
        MediaKind::Mesh | MediaKind::Splat => {
            "Drag into a Set or the Node Graph. It is seen in a Set, and not on the Timeline"
        }
    }
}

/// The kind of `asset`, and what the probe found of it that its kind has.
pub(crate) fn facts(ui: &mut Ui, asset: &Asset) {
    ui.weak(kind_text(asset.kind()));
    if let Some((width, height)) = asset.spec.size() {
        ui.label(size_text(width, height));
    }
    match &asset.spec {
        MediaSpec::Video(video) => {
            ui.label(duration_text(video.duration));
            ui.label(frame_rate_text(video.frame_rate));
            match &video.sound {
                Some(VideoSound::Heard(sound)) => {
                    ui.weak("Sound");
                    ui.label(duration_text(sound.duration));
                    ui.label(sample_rate_text(sound.sample_rate));
                    ui.label(channels_text(sound.channels));
                }
                Some(VideoSound::Silent { note: None }) => {
                    ui.weak("No sound");
                }
                Some(VideoSound::Silent { note: Some(note) }) => {
                    ui.weak("No sound that can be read").on_hover_text(note);
                }
                // Being measured.
                None => {}
            }
        }
        MediaSpec::Audio(audio) => {
            ui.label(duration_text(audio.duration));
            ui.label(sample_rate_text(audio.sample_rate));
            ui.label(channels_text(audio.channels));
        }
        MediaSpec::Image(_) => {}
        MediaSpec::Mesh(mesh) => {
            ui.label(count_text(mesh.triangles, "triangle"));
            ui.label(count_text(mesh.materials.into(), "material"));
            ui.label(size_text_3d(&mesh.bounds.corrected(&asset.correction)));
            if mesh.animated {
                ui.weak("Doesn't move here")
                    .on_hover_text("Its animation is ignored");
            }
        }
        MediaSpec::Splat(splat) => {
            ui.label(count_text(splat.gaussians, "Gaussian"));
            ui.label(format!("degree {}", splat.degree))
                .on_hover_text("How finely its colour changes with the side it is seen from");
            ui.label(size_text_3d(&splat.bounds.corrected(&asset.correction)));
            if splat.is_heavy() {
                ui.colored_label(legible::warning(ui.visuals()), "Heavy")
                    .on_hover_text(format!(
                        "It has more than {}, and a Set with it may be slow to draw. A program \
                         that edits splats can make one with fewer",
                        count_text(SplatSpec::BUDGET, "Gaussian")
                    ));
            }
        }
    }
}

/// The Asset let go over `area` this frame, if one was, for another panel to take.
pub(crate) fn drop_target(ui: &Ui, area: egui::Rect) -> Option<AssetId> {
    rows::dropped(ui, area, |DraggedAsset(asset)| Some(asset))
}

/// The 3D Asset let go over `area` this frame, if one was, where only others can go.
/// While it is dragged there, the pointer says so.
pub(crate) fn misplaced<'a>(ui: &Ui, area: egui::Rect, project: &'a Project) -> Option<&'a Asset> {
    let ctx = ui.ctx();
    let DraggedAsset(dragged) = *DragAndDrop::payload::<DraggedAsset>(ctx)?;
    let asset = project.asset(dragged).ok()?;
    let (released, at) = ctx.input(|i| (i.pointer.any_released(), i.pointer.latest_pos()));
    if !asset.kind().is_three_d() || !at.is_some_and(|at| area.contains(at)) {
        return None;
    }
    if !released {
        ctx.set_cursor_icon(CursorIcon::NotAllowed);
        return None;
    }
    DragAndDrop::clear_payload(ctx);
    Some(asset)
}

/// How an Asset is added to a Node Graph: a Node type with no inputs and one
/// Asset param, and the name of that param. Asking the registered types
/// rather than naming one keeps the panel apart from the Node types the
/// engine happens to have.
pub(crate) fn source_type(types: &[NodeTypeDescriptor]) -> Option<(NodeTypeId, String)> {
    types
        .iter()
        .find_map(|node_type| Some((node_type.id.clone(), node_type.source_param()?.to_owned())))
}

fn kind_text(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "Video",
        MediaKind::Image => "Image",
        MediaKind::Audio => "Audio",
        MediaKind::Mesh => "Mesh",
        MediaKind::Splat => "Splat",
    }
}

/// So many of `what`, with its thousands set apart.
fn count_text(count: u64, what: &str) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    let plural = if count == 1 { "" } else { "s" };
    format!("{text} {what}{plural}")
}

/// How wide, high and deep `space` is, in metres.
fn size_text_3d(bounds: &BoundingBox) -> String {
    let side = |axis: usize| bounds.to[axis].value() - bounds.from[axis].value();
    format!("{:.2} × {:.2} × {:.2} m", side(0), side(1), side(2))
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

/// Samples per second in kilohertz, as short as is exact: 44100 is 44.1.
fn sample_rate_text(rate: u32) -> String {
    format!("{} kHz", f64::from(rate) / 1000.0)
}

fn channels_text(channels: u32) -> String {
    match channels {
        1 => "Mono".to_owned(),
        2 => "Stereo".to_owned(),
        more => format!("{more} channels"),
    }
}

fn value(rational: Rational) -> f64 {
    rational.num() as f64 / f64::from(rational.den())
}

#[cfg(test)]
mod tests {
    use studio_core::Millionths;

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
    fn sound_is_described_by_its_sample_rate_and_channels() {
        assert_eq!(sample_rate_text(44_100), "44.1 kHz");
        assert_eq!(sample_rate_text(48_000), "48 kHz");
        assert_eq!(channels_text(1), "Mono");
        assert_eq!(channels_text(2), "Stereo");
        assert_eq!(channels_text(6), "6 channels");
    }

    #[test]
    fn a_mesh_is_described_by_its_count_and_its_size() {
        assert_eq!(count_text(1, "material"), "1 material");
        assert_eq!(count_text(999, "triangle"), "999 triangles");
        assert_eq!(count_text(1_234_567, "triangle"), "1,234,567 triangles");
        let bounds = BoundingBox {
            from: [Millionths::ZERO; 3],
            to: [0.45, 0.9, 1.0].map(|metres| Millionths::new(metres).unwrap()),
        };
        assert_eq!(size_text_3d(&bounds), "0.45 × 0.90 × 1.00 m");
    }

    #[test]
    fn a_duration_is_written_in_seconds_to_the_hundredth() {
        assert_eq!(duration_text(rational(1001, 1000)), "1.00 s");
        assert_eq!(duration_text(rational(5, 2)), "2.50 s");
    }
}
