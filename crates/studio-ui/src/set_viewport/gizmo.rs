//! The handles by which the pointer moves and turns the camera, a Set Piece or a
//! light, over `transform-gizmo`. No other module names that crate, so that it can
//! be swapped (ADR-0012).
//!
//! They are those of a tripod's head: arrows and squares move what they hold along
//! the world's axes and the circle at its middle across the view, while rings
//! pan it about the world's up, tilt it about its own right and roll it about
//! its line of sight. A level camera so stays level when it is panned. A light has
//! those of them that change something, and a Set Piece has others to scale it along
//! its own axes.

use egui::{Mesh, Pos2, Rect, Response, Ui, epaint::Vertex};
use studio_core::{Camera, CameraAngles, LightKind, Millionths, SetItemId};
use studio_render::{View, light_position};
use transform_gizmo::math::Transform;
use transform_gizmo::{
    EnumSet, Gizmo, GizmoConfig, GizmoInteraction, GizmoMode, GizmoOrientation, GizmoResult,
    enum_set,
};

use crate::set_parts;

/// What handles can hold, as it stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Movable {
    Camera(Camera),
    SetPiece(studio_core::Transform),
    Light(LightKind),
}

/// How far a drag has taken something.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Move {
    from: Movable,
    to: Movable,
}

/// What the handles of a Set Piece do to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Grip {
    #[default]
    Move,
    Scale,
}

/// The least that a side is scaled to by a handle.
const LEAST_SCALE: f64 = 1e-3;

/// What the pointer does with the handles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Handled {
    /// It is elsewhere.
    No,
    /// It is over one.
    Over,
    /// It has taken what they hold here, and holds on.
    Dragged(Move),
    /// It has let go of it here.
    Dropped(Move),
}

/// The handles, and the drag of one.
#[derive(Debug, Clone, Default)]
pub(super) struct Handles {
    /// What they hold, if not the camera.
    of: Option<SetItemId>,
    /// Along and about the world's axes, and about its own.
    world: Gizmo,
    own: Gizmo,
    drag: Option<Drag>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    /// Where it is, as finely as the pointer says.
    now: Transform,
    by: Move,
    /// Whether the pointer has moved since it took hold.
    moved: bool,
}

impl Handles {
    /// Whose they are, if not the camera's.
    pub(super) fn of(&self) -> Option<SetItemId> {
        self.of
    }

    /// Follows the pointer over `area` of `picture`, which shows `view`, at the
    /// handles of `held`, which is the item `of` or else the camera.
    pub(super) fn show(
        &mut self,
        ui: &Ui,
        (picture, area): (&Response, Rect),
        view: &View,
        (of, held): (Option<SetItemId>, &Movable),
        grip: Grip,
    ) -> Handled {
        if self.of != of {
            *self = Handles {
                of,
                ..Handles::default()
            };
        }
        let [world, own] = held.modes(grip);
        let config = |modes, orientation| config(ui, area, view, modes, orientation);
        (self.world).update_config(config(world, GizmoOrientation::Global));
        self.own.update_config(config(own, GizmoOrientation::Local));

        let (pressed, delta) =
            ui.input(|input| (input.pointer.primary_pressed(), input.pointer.delta()));
        let is_held =
            picture.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_down());
        let at = picture.interact_pointer_pos().or(picture.hover_pos());
        let mut now = self.drag.map_or_else(|| held.transform(), |drag| drag.now);
        let mut result = None;
        let mut interaction = GizmoInteraction {
            cursor_pos: at.unwrap_or(area.min).into(),
            hovered: at.is_some(),
            drag_started: pressed && is_held,
            dragging: is_held,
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
                    by: Move {
                        from: *held,
                        to: *held,
                    },
                    moved: false,
                });
                drag.now = now;
                drag.moved |= delta != egui::Vec2::ZERO && !pressed;
                if drag.moved {
                    drag.by.to = drag.by.to.put(how, &now);
                }
                self.drag = Some(drag);
                Handled::Dragged(drag.by)
            }
            // Where the pointer is now says nothing of where it is to be.
            (None, Some(drag)) if is_held => Handled::Dragged(drag.by),
            (None, Some(drag)) => {
                self.drag = None;
                match drag.moved {
                    true => Handled::Dropped(drag.by),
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

impl Move {
    /// `now` with what the drag has changed, and everything else as it is now:
    /// somebody else may have changed that meanwhile.
    pub(super) fn of(&self, now: Movable) -> Movable {
        match (self.from, self.to, now) {
            (Movable::SetPiece(from), Movable::SetPiece(to), Movable::SetPiece(mut now)) => {
                changed(&mut now.position, from.position, to.position);
                changed(&mut now.rotation, from.rotation, to.rotation);
                changed(&mut now.scale, from.scale, to.scale);
                Movable::SetPiece(now)
            }
            (Movable::Light(from), Movable::Light(to), Movable::Light(mut now)) => {
                let positions = from.position().zip(to.position());
                if let Some((position, (from, to))) = now.position_mut().zip(positions) {
                    changed(position, from, to);
                }
                let directions = from.direction().zip(to.direction());
                if let Some((direction, (from, to))) = now.direction_mut().zip(directions) {
                    changed(direction, from, to);
                }
                Movable::Light(now)
            }
            _ => self.to,
        }
    }
}

fn changed<T: PartialEq>(now: &mut T, from: T, to: T) {
    if from != to {
        *now = to;
    }
}

impl Movable {
    /// Where its handles are.
    pub(super) fn position(&self) -> [f64; 3] {
        match self {
            Movable::Camera(camera) => camera.position.map(Millionths::value),
            Movable::SetPiece(transform) => transform.position.map(Millionths::value),
            Movable::Light(kind) => light_position(kind),
        }
    }

    /// The handles along and about the world's axes, and along and about its own.
    fn modes(&self, grip: Grip) -> [EnumSet<GizmoMode>; 2] {
        let moves = GizmoMode::all_translate();
        let pans = enum_set!(GizmoMode::RotateY);
        let tilts = enum_set!(GizmoMode::RotateX);
        match (self, grip) {
            (Movable::SetPiece(_), Grip::Scale) => [EnumSet::empty(), GizmoMode::all_scale()],
            (Movable::Camera(_) | Movable::SetPiece(_), _) => {
                [moves | pans, tilts | GizmoMode::RotateZ]
            }
            // It is nowhere, or turned no way, or looks the same however it rolls.
            (Movable::Light(LightKind::Point { .. }), _) => [moves, EnumSet::empty()],
            (Movable::Light(LightKind::Spot { .. }), _) => [moves | pans, tilts],
            (Movable::Light(LightKind::Directional { .. }), _) => [pans, tilts],
        }
    }

    fn transform(&self) -> Transform {
        let (scale, rotation) = match self {
            Movable::Camera(camera) => ([1.0; 3], camera.rotation),
            Movable::SetPiece(transform) => {
                (transform.scale.map(Millionths::value), transform.rotation)
            }
            Movable::Light(kind) => ([1.0; 3], rotation_of(kind)),
        };
        let rotation = rotation.map(Millionths::value);
        Transform::from_scale_rotation_translation(scale, rotation, self.position())
    }

    /// The same where `how` has taken it, with everything else as it was: moved,
    /// it is turned as before to the last digit. As far as anything goes, if it
    /// was to go further.
    fn put(mut self, how: GizmoResult, to: &Transform) -> Movable {
        let (position, rotation, scale) = match &mut self {
            Movable::Camera(camera) => {
                (Some(&mut camera.position), Some(&mut camera.rotation), None)
            }
            Movable::SetPiece(transform) => (
                Some(&mut transform.position),
                Some(&mut transform.rotation),
                Some(&mut transform.scale),
            ),
            Movable::Light(kind) => {
                if let GizmoResult::Rotation { .. } = how {
                    shine_along(kind, to.rotation.into());
                }
                (kind.position_mut(), None, None)
            }
        };
        match how {
            GizmoResult::Translation { .. } => set(position, to.translation.into()),
            GizmoResult::Rotation { .. } | GizmoResult::Arcball { .. } => {
                set(rotation, to.rotation.into());
            }
            GizmoResult::Scale { .. } => {
                let sides: [f64; 3] = to.scale.into();
                let sides = scale.as_ref().map(|now| {
                    [0, 1, 2].map(|i| match now[i].value() {
                        now if (now - sides[i]).abs() < 1e-9 => now,
                        // Scaled to nothing it could never be scaled back.
                        _ => sides[i].abs().max(LEAST_SCALE).copysign(sides[i]),
                    })
                });
                if let Some(sides) = sides {
                    set(scale, sides);
                }
            }
        }
        self
    }
}

fn set<const N: usize>(numbers: Option<&mut [Millionths; N]>, to: [f64; N]) {
    if let Some(numbers) = numbers {
        *numbers = set_parts::kept(to);
    }
}

/// How a camera is turned that looks where a light shines.
fn rotation_of(kind: &LightKind) -> [Millionths; 4] {
    let [turn, tilt] = kind.direction().map_or([0.0; 2], set_parts::aim);
    CameraAngles {
        pan: -turn,
        tilt,
        roll: 0.0,
    }
    .rotation()
}

/// Lets a light shine where a camera looks that is turned so.
fn shine_along(kind: &mut LightKind, rotation: [f64; 4]) {
    let camera = Camera {
        rotation: set_parts::kept(rotation),
        ..Camera::default()
    };
    let [_, _, back] = camera.axes();
    set(kind.direction_mut(), back.map(|part| -part));
}
