//! What the pointer does to what is in the Set: it selects there, moves what is
//! selected by its handles, and puts new things where it is.

use egui::{Pos2, Rect, Response, Ui, Vec2, pos2};
use studio_core::api::Command;
use studio_core::{
    Camera, LightChange, Millionths, ProjectId, ResolvedSet, SetHolder, SetItemId, SetPieceChange,
    Transform,
};
use studio_render::{Target, View};

use super::gizmo::{Grip, Movable, Move};
use super::list::{self, Asked, Put, Shown};
use super::screen::Screen;
use super::{Outcome, SetViewport};
use crate::assets;
use crate::selection::{Selection, SetPart};
use crate::set_parts::{self, Held};

/// How near the pointer has to come to what is thin, in points.
const REACH: f32 = 10.0;
/// How large what can be done about something inherited is at most, in points.
const OFFERS: Vec2 = Vec2::new(150.0, 92.0);

/// Something in the Set, as it is or as a drag has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Arranged {
    pub(super) item: SetItemId,
    pub(super) to: Movable,
}

/// The picture, and what of it the pointer finds.
#[derive(Clone, Copy)]
pub(super) struct Pointed<'a> {
    pub(super) response: &'a Response,
    /// The part of it that shows the Set.
    pub(super) picture: Rect,
    pub(super) shown: Shown<'a>,
    /// What was drawn last, which is what the user sees.
    pub(super) screen: &'a Screen,
}

impl Pointed<'_> {
    /// Where something of a size is put that is to stand `at` somewhere.
    fn position(&self, at: Option<Pos2>, size: [[f64; 3]; 2]) -> [f64; 3] {
        let point = at.and_then(|at| point(self.picture, at));
        let found = point.and_then(|at| self.screen.picture()?.position_on(at, size));
        found.unwrap_or_else(|| list::at_the_origin(size))
    }
}

impl Arranged {
    /// `item` as `set` has it.
    pub(super) fn of(set: &ResolvedSet, item: SetItemId) -> Option<Arranged> {
        let pieces = set.set_pieces.iter().map(|resolved| &resolved.piece);
        let mut pieces = pieces.filter(|piece| piece.id == item);
        let mut lights = set.lights.iter().filter(|light| light.id == item);
        let piece = pieces
            .next()
            .map(|piece| Movable::SetPiece(piece.transform));
        let light = || lights.next().map(|it| Movable::Light(it.settings.kind));
        piece.or_else(light).map(|to| Arranged { item, to })
    }

    /// The same once a drag has taken it so far.
    pub(super) fn moved(&self, by: Move) -> Arranged {
        Arranged {
            to: by.of(self.to),
            ..*self
        }
    }

    /// Has it so in `set`, if it is there.
    pub(super) fn show_in(&self, set: &mut ResolvedSet) {
        match self.to {
            Movable::SetPiece(transform) => {
                let pieces = set
                    .set_pieces
                    .iter_mut()
                    .map(|resolved| &mut resolved.piece);
                for piece in pieces.filter(|piece| piece.id == self.item) {
                    piece.transform = transform;
                }
            }
            Movable::Light(kind) => {
                for light in set.lights.iter_mut().filter(|light| light.id == self.item) {
                    light.settings.kind = kind;
                }
            }
            Movable::Camera(_) => {}
        }
    }

    /// What makes the project's so, which has it as `before`.
    pub(super) fn command(&self, project: ProjectId, before: &Movable) -> Option<Command> {
        let item = self.item;
        match (self.to, *before) {
            (Movable::SetPiece(to), Movable::SetPiece(before)) => moved(project, item, before, to),
            (Movable::Light(to), Movable::Light(before)) if to != before => {
                Some(Command::UpdateLight {
                    project,
                    item,
                    change: LightChange {
                        kind: Some(to),
                        ..LightChange::default()
                    },
                })
            }
            _ => None,
        }
    }
}

/// What takes the Set Piece `item` from where it is to where it isn't yet.
fn moved(project: ProjectId, item: SetItemId, from: Transform, to: Transform) -> Option<Command> {
    let change = SetPieceChange {
        position: (to.position != from.position).then_some(to.position),
        rotation: (to.rotation != from.rotation).then_some(to.rotation),
        scale: (to.scale != from.scale).then_some(to.scale),
        ..SetPieceChange::default()
    };
    (change != SetPieceChange::default()).then_some(Command::UpdateSetPiece {
        project,
        item,
        change,
    })
}

/// Where `at` is in `picture`, from -1 to 1 to the right and up.
fn point(picture: Rect, at: Pos2) -> Option<[f64; 2]> {
    let off = (at - picture.center()) / (picture.size() / 2.0);
    picture
        .contains(at)
        .then_some([f64::from(off.x), f64::from(-off.y)])
}

impl SetViewport {
    /// Follows what the user does in the picture beside the handles. `piece` is the Set
    /// Piece that is selected, if it can be changed, and `camera` the one at the playhead.
    pub(super) fn arrange(
        &mut self,
        ui: &Ui,
        on: Pointed<'_>,
        is_clicked: bool,
        (piece, camera): (Option<Arranged>, &Camera),
        out: &mut Outcome,
    ) {
        if is_clicked {
            self.pick(on, out);
        }
        out.arranges(self.take_dropped(ui, on));
        let asked = self.menu(on, piece.is_some());
        self.take(asked, on.shown.shot.id, out);
        if let Some(put) = self.put.take() {
            out.arranges(self.put_at_once(on.shown.id, piece, put, camera, on.screen));
        }
    }

    /// Selects what the pointer was clicked on. The camera has the handles whenever
    /// nothing in the Set is selected.
    fn pick(&mut self, on: Pointed<'_>, out: &mut Outcome) {
        let Some(at) = on.response.interact_pointer_pos() else {
            return;
        };
        let sides = [on.picture.width(), on.picture.height()];
        let reach = sides.map(|side| f64::from(2.0 * REACH / side));
        let point = point(on.picture, at);
        let target = point.and_then(|at| on.screen.picture()?.under(at, reach));
        let shot = on.shown.shot.id;
        match target {
            Some(Target::Item(item)) => {
                let part = SetPart::Item(item);
                if let Some(held) = set_parts::find(on.shown.project, shot, part)
                    && let SetHolder::Shot(_) = held.holder
                {
                    self.set_scope(held.holder);
                }
                self.list.focus_on(None);
                out.select = Some(Selection::InSet { shot, part });
            }
            Some(Target::Camera) | None => {
                if on.shown.selected.is_some() {
                    out.select = Some(Selection::Shot(shot));
                }
            }
        }
    }

    /// Places the Asset that was let go over the picture, if one was.
    fn take_dropped(&mut self, ui: &Ui, on: Pointed<'_>) -> Option<Command> {
        let asset = assets::drop_target(ui, on.picture)?;
        let at = ui.input(|input| input.pointer.latest_pos());
        let of = (on.shown.id, on.shown.project);
        let command = list::placing(of, on.shown.scope, asset, &|size| on.position(at, size));
        self.notice = match command {
            Some(_) => None,
            None => Some("Only a mesh or a splat can stand in a Set.".to_owned()),
        };
        command
    }

    /// The menu of what can be done where the other button of the pointer is clicked.
    fn menu(&mut self, on: Pointed<'_>, is_set_piece: bool) -> Asked {
        if on.response.secondary_clicked() {
            self.menu_at = on.response.interact_pointer_pos();
        }
        let at = self.menu_at;
        let mut asked = Asked::default();
        on.response.context_menu(|ui| {
            list::add_menu(ui, on.shown, &|size| on.position(at, size), &mut asked);
            if is_set_piece {
                ui.separator();
                list::put_buttons(ui, true, &mut asked);
            }
        });
        asked
    }

    /// Puts the Set Piece `piece` somewhere else at once, or says why it can't be.
    fn put_at_once(
        &mut self,
        project: ProjectId,
        piece: Option<Arranged>,
        put: Put,
        camera: &Camera,
        screen: &Screen,
    ) -> Option<Command> {
        let to = piece.and_then(|piece| elsewhere(piece, put, camera, screen));
        let command = piece
            .zip(to)
            .and_then(|(piece, to)| to.command(project, &piece.to));
        self.notice = match (to, &command) {
            (None, _) => Some("It can't be put there now.".to_owned()),
            (Some(_), None) => Some("It is there already.".to_owned()),
            (Some(_), Some(_)) => None,
        };
        command
    }
}

fn elsewhere(piece: Arranged, put: Put, camera: &Camera, screen: &Screen) -> Option<Arranged> {
    let Movable::SetPiece(mut to) = piece.to else {
        return None;
    };
    match put {
        Put::OnTheFloor => {
            let by = screen.picture()?.to_the_floor(piece.item)?;
            to.position[1] = Millionths::new(to.position[1].value() + by)?;
        }
        Put::AtTheCamera => {
            to.position = camera.position;
            // The front of an Asset is at its z and a camera looks along its own -z, so
            // the Asset faces the camera once it is moved ahead of it. What a picture was
            // lifted into is at -z, which is where the camera saw it.
            to.rotation = camera.rotation;
        }
    }
    let to = Movable::SetPiece(to);
    Some(Arranged { to, ..piece })
}

/// The switch of what the handles of a Set Piece do, in a corner of `picture`. Returns
/// what they do from now on.
pub(super) fn grips(ui: &mut Ui, picture: Rect, grip: Grip) -> Grip {
    let room = picture.shrink(ui.spacing().item_spacing.x);
    let room = room.with_min_y(room.bottom() - ui.spacing().interact_size.y);
    let mut inside = ui.new_child(egui::UiBuilder::new().id_salt("grips").max_rect(room));
    inside.shrink_clip_rect(picture);
    let mut now = grip;
    inside.horizontal(|ui| {
        for (to, name, about) in [
            (Grip::Move, "Move", "Its handles move and turn it"),
            (
                Grip::Scale,
                "Scale",
                "Its handles scale it along its own sides",
            ),
        ] {
            let button = egui::Button::new(name).small().selected(grip == to);
            if ui.add(button).on_hover_text(about).clicked() {
                now = to;
            }
        }
    });
    now
}

/// Offers beside `held`, which is the Location's, what can be done about it while
/// changes are for the Shot alone.
pub(super) fn offers(
    ui: &mut Ui,
    picture: Rect,
    view: &View,
    shown: Shown<'_>,
    held: Held<'_>,
    place: [f64; 3],
) -> Asked {
    let mut asked = Asked::default();
    let [x, y] = view.seen(place).unwrap_or_default();
    let at = picture.center() + Vec2::new(x as f32, -y as f32) * picture.size() / 2.0;
    let last = (picture.max - OFFERS).max(picture.min);
    let at = pos2(at.x + 2.0 * REACH, at.y + 2.0 * REACH).clamp(picture.min, last);
    let room = Rect::from_min_size(at, OFFERS).intersect(picture);
    let mut inside = ui.new_child(egui::UiBuilder::new().id_salt("instead").max_rect(room));
    inside.shrink_clip_rect(picture);
    // What is clicked on between the buttons isn't what is behind.
    let solid = egui::UiBuilder::new().sense(egui::Sense::click_and_drag());
    inside.scope_builder(solid, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            list::instead_of_handles(ui, shown, held, &mut asked);
        });
    });
    asked
}
