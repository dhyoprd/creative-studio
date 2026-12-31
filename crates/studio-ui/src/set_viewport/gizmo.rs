//! The handles by which the pointer moves and turns the camera, over
//! `transform-gizmo`. No other module names that crate, so that it can be
//! swapped (ADR-0012).
//!
//! They are those of a tripod's head: arrows and squares move the camera along
//! the world's axes and the circle at its middle across the view, while rings
//! pan it about the world's up, tilt it about its own right and roll it about
//! its line of sight. A level camera so stays level when it is panned.

use egui::{Mesh, Pos2, Rect, Response, Ui, epaint::Vertex};
use studio_core::{Camera, Millionths};
use studio_render::View;
use transform_gizmo::math::Transform;
use transform_gizmo::{
    EnumSet, Gizmo, GizmoConfig, GizmoInteraction, GizmoMode, GizmoOrientation, GizmoResult,
    enum_set,
};

/// What the pointer does with the handles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Handled {
    /// It is elsewhere.
    No,
    /// It is over one.
    Over,
    /// It has taken the camera here, and holds on.
    Dragged(Camera),
    /// It has let go of the camera here.
    Dropped(Camera),
}

/// The handles, and the drag of one.
#[derive(Debug, Clone, Default)]
pub(super) struct Handles {
    /// Along and about the world's axes, and about the camera's.
    world: Gizmo,
    own: Gizmo,
    drag: Option<Drag>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    /// Where the camera is, as finely as the pointer says.
    now: Transform,
    camera: Camera,
    /// Whether the pointer has moved since it took hold.
    moved: bool,
}

impl Handles {
    /// Follows the pointer over `picture`, which shows `view`, at the handles
    /// of `camera`.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        picture: &Response,
        view: &View,
        camera: &Camera,
    ) -> Handled {
        let area = picture.rect;
        let world = GizmoMode::all_translate() | GizmoMode::RotateY;
        let own = enum_set!(GizmoMode::RotateX | GizmoMode::RotateZ);
        let config = |modes, orientation| config(ui, area, view, modes, orientation);
        (self.world).update_config(config(world, GizmoOrientation::Global));
        self.own.update_config(config(own, GizmoOrientation::Local));

        let (pressed, delta) =
            ui.input(|input| (input.pointer.primary_pressed(), input.pointer.delta()));
        let held =
            picture.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_down());
        let at = picture.interact_pointer_pos().or(picture.hover_pos());
        let mut now = self.drag.map_or_else(|| transform(camera), |drag| drag.now);
        let mut result = None;
        let mut interaction = GizmoInteraction {
            cursor_pos: at.unwrap_or(area.min).into(),
            hovered: at.is_some(),
            drag_started: pressed && held,
            dragging: held,
        };
        for gizmo in [&mut self.world, &mut self.own] {
            if let Some((how, to)) = gizmo.update(interaction, &[now]) {
                now = to[0];
                result = Some(how);
            }
            // Where two handles cross, the pointer has the first.
            interaction.hovered &= !gizmo.is_focused();
        }
        let over = at.is_some() && !interaction.hovered;

        match (result, self.drag) {
            (Some(how), drag) => {
                let mut drag = drag.unwrap_or(Drag {
                    now,
                    camera: *camera,
                    moved: false,
                });
                drag.now = now;
                drag.moved |= delta != egui::Vec2::ZERO && !pressed;
                if drag.moved {
                    drag.camera = put(drag.camera, how, &now);
                }
                self.drag = Some(drag);
                Handled::Dragged(drag.camera)
            }
            (None, Some(drag)) => {
                self.drag = None;
                match drag.moved {
                    true => Handled::Dropped(drag.camera),
                    false => Handled::Over,
                }
            }
            (None, None) if over => Handled::Over,
            (None, None) => Handled::No,
        }
    }

    /// Whether the pointer holds one.
    pub(super) fn are_held(&self) -> bool {
        self.drag.is_some()
    }

    /// Draws the handles in `area`, as they were last shown.
    pub(super) fn draw(&self, ui: &Ui, area: Rect) {
        let active = |gizmo: &Gizmo| self.drag.is_some() && gizmo.is_focused();
        let painter = ui.painter_at(area);
        for (gizmo, other) in [(&self.own, &self.world), (&self.world, &self.own)] {
            // While one is dragged only that one is there.
            if active(other) {
                continue;
            }
            let drawn = gizmo.draw();
            let vertices = (drawn.vertices.into_iter().zip(drawn.colors))
                .map(|(at, [r, g, b, a])| Vertex {
                    pos: at.into(),
                    uv: Pos2::ZERO,
                    color: egui::Rgba::from_rgba_premultiplied(r, g, b, a).into(),
                })
                .collect();
            painter.add(Mesh {
                indices: drawn.indices,
                vertices,
                ..Mesh::default()
            });
        }
    }
}

fn config(
    ui: &Ui,
    viewport: Rect,
    view: &View,
    modes: EnumSet<GizmoMode>,
    orientation: GizmoOrientation,
) -> GizmoConfig {
    // Column by column here, and row by row there.
    let rows = |matrix: studio_render::Matrix| {
        std::array::from_fn::<[f64; 4], 4, _>(|row| matrix.map(|column| column[row]))
    };
    GizmoConfig {
        view_matrix: rows(view.to_eye()).into(),
        projection_matrix: rows(view.to_clip()).into(),
        viewport,
        modes,
        orientation,
        pixels_per_point: ui.ctx().pixels_per_point(),
        ..GizmoConfig::default()
    }
}

fn transform(camera: &Camera) -> Transform {
    Transform::from_scale_rotation_translation(
        [1.0; 3],
        camera.rotation.map(Millionths::value),
        camera.position.map(Millionths::value),
    )
}

/// `camera` where `how` has taken it, with everything else as it was: moved,
/// it is turned as before to the last digit. As far as a camera goes, if it
/// was to go further.
fn put(mut camera: Camera, how: GizmoResult, to: &Transform) -> Camera {
    match how {
        GizmoResult::Translation { .. } => {
            let position: [f64; 3] = to.translation.into();
            let most = Millionths::MAX.value();
            let number = |value: f64| Millionths::new(value.clamp(-most, most));
            for (is, to) in camera.position.iter_mut().zip(position) {
                *is = number(to).unwrap_or(*is);
            }
        }
        GizmoResult::Rotation { .. } | GizmoResult::Arcball { .. } => {
            let rotation: [f64; 4] = to.rotation.into();
            for (is, to) in camera.rotation.iter_mut().zip(rotation) {
                *is = Millionths::new(to).unwrap_or(*is);
            }
        }
        // There is no handle for it.
        GizmoResult::Scale { .. } => {}
    }
    camera
}
