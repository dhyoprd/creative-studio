//! The Set Viewport: the Set of the selected Shot, from outside or through the
//! lens of its virtual camera, over a strip of Shot-local time to scrub. It is drawn
//! from the project this window shows, so an edit, an undo or another
//! client's change is seen as everywhere else. Where it is looked at from is
//! UI state and goes through no API.

mod arrange;
mod clip;
mod controls;
mod edit;
mod files;
mod gizmo;
mod list;
mod screen;
mod strip;

use egui::{
    Align, Color32, EventFilter, Key, Layout, Modifiers, PointerButton, Pos2, Rect, Response,
    RichText, Sense, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use studio_core::api::{Command, Reply};
use studio_core::{
    Camera, CameraKey, CameraPath, Error, Format, Owner, Project, ProjectId, Rational, ResolvedSet,
    Revision, SceneId, SetHolder, SetItemId, Shot, ShotId,
};
use studio_render::{DrawState, Eye, Orbit, SetView, View};

use arrange::{Arranged, Pointed};
pub(crate) use clip::longest_fed;
use controls::MoveForm;
use edit::Change;
pub(crate) use edit::Edit;
pub(crate) use files::Files;
use gizmo::{Grip, Handled, Handles, Movable, Move};
use list::{Asked, ItemList, Put, Shown};
pub(crate) use screen::Screen;
use strip::Strip;

use crate::legible;
use crate::selection::{Selection, SetPart};
use crate::set_parts;
use crate::viewport::letterboxed;
use crate::{Panel, timecode};

/// How far a press of an arrow key turns the view from outside, in points of
/// a drag, and how much nearer a press of plus comes.
const PRESS: f32 = 24.0;
const STEP: f64 = 1.2;
/// How many radians a drag over a point turns.
const TURN: f64 = 0.01;

/// How to work the view from outside.
const OUTSIDE: &str = "Click something to select it, and drag its handles. The camera has them \
     when nothing is selected. Anywhere else, drag to look around, drag with the right button to \
     move, and scroll to come nearer. With the keyboard: the arrows, with Shift to move, and + and \
     \u{2212}.";
const UNLIT: &str = "Nothing lights this Set, so it is lit evenly";
const LENS: &str = "What the camera films, in the project's primary Format";

/// From where the Shot's Set is looked at, and when.
#[derive(Debug, Default)]
pub(crate) struct SetViewport {
    through_the_lens: bool,
    orbit: Orbit,
    /// The Shot its playhead was last put in, and where, in seconds from the
    /// Shot's start.
    playhead: Option<(ShotId, Rational)>,
    handles: Handles,
    /// What the handles of a Set Piece do.
    grip: Grip,
    /// Whether a drag of a handle was given up whose button is still down.
    abandoned: bool,
    strip: Strip,
    form: MoveForm,
    /// Why what the user tried last can't be.
    notice: Option<String>,
    /// The Shot's camera as a drag has it, shown until the project does.
    draft: Option<(ShotId, CameraPath)>,
    /// The same of something in its Set, by how far it was dragged.
    arranged: Option<(SetItemId, Move)>,
    /// Where the pointer was when its menu was opened.
    menu_at: Option<Pos2>,
    pub(crate) files: Files,
    /// Whether the user wants the picture alone.
    without_list: bool,
    list: ItemList,
    /// The Scene whose Location the user changes, for as long as a Shot of it is
    /// selected. Otherwise it is the Shot alone.
    location: Option<SceneId>,
    /// What was placed from here, and since when it is there. It is selected once it
    /// is shown.
    placed: Option<(SetItemId, Revision)>,
    /// Where the selected Set Piece is to be put.
    put: Option<Put>,
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// A change of the Shot's virtual camera.
    pub(crate) camera: Option<Edit>,
    /// A change of what is in the Set.
    pub(crate) arrange: Option<Command>,
    pub(crate) select: Option<Selection>,
}

impl Outcome {
    /// Asks for `command` too, if it is one. There is never more than one at a time.
    fn arranges(&mut self, command: Option<Command>) {
        self.arrange = command.or(self.arrange.take());
    }
}

impl SetViewport {
    /// Who the changes of the Set of `shot` are for.
    pub(crate) fn scope(&self, project: &Project, shot: ShotId) -> SetHolder {
        let scene = project.storyboard.scene_of(shot).map(|scene| scene.id);
        match scene.filter(|scene| self.location == Some(*scene)) {
            Some(scene) => SetHolder::Scene(scene),
            None => SetHolder::Shot(shot),
        }
    }

    fn set_scope(&mut self, scope: SetHolder) {
        self.location = match scope {
            SetHolder::Scene(scene) => Some(scene),
            SetHolder::Shot(_) => None,
        };
    }

    /// Says what is `selected` now. Who leaves a Scene changes its Location no more,
    /// and has to say so again when they are back.
    pub(crate) fn went_to(&mut self, project: &Project, selected: Option<ShotId>) {
        let scene = selected.and_then(|shot| project.storyboard.scene_of(shot));
        self.location = self
            .location
            .filter(|of| scene.is_some_and(|scene| scene.id == *of));
    }

    /// Takes in the answer to something that was placed. Returns whether it was that,
    /// and nothing else has to be said of it.
    pub(crate) fn answered(&mut self, result: &Result<Reply, Error>) -> bool {
        let Ok(Reply::SetItemPlaced { revision, item }) = result else {
            return false;
        };
        self.placed = Some((*item, *revision));
        true
    }

    /// What is to be selected instead of `selection` in `project` as it is shown `at`
    /// this revision: what was placed, unless the user has gone on to something else
    /// meanwhile.
    pub(crate) fn next(
        &mut self,
        project: &Project,
        at: Revision,
        selection: Selection,
    ) -> Option<Selection> {
        let (item, _) = self.placed.take_if(|(_, since)| at >= *since)?;
        if let Selection::Node { .. } = selection {
            return None;
        }
        let shot = selection.shot()?;
        let part = SetPart::Item(item);
        set_parts::find(project, shot, part)?;
        self.list.focus_on(Some(part));
        Some(Selection::InSet { shot, part })
    }

    /// Where its playhead is in `shot`, in seconds from the Shot's start.
    pub(crate) fn playhead(&self, shot: ShotId) -> Rational {
        let put = self.playhead.filter(|(of, _)| *of == shot);
        put.map_or(Rational::ZERO, |(_, time)| time)
    }

    /// Draws the Set of the Shot that is selected, or says why there is none, and
    /// returns what the user wants of it. `clip` is how long the longest video is
    /// that the camera feeds, and `settled` is whether the project is
    /// shown with all that was asked for.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        (id, project): (ProjectId, &Project),
        selection: Selection,
        clip: Option<Rational>,
        settled: bool,
        screen: &mut Screen,
    ) -> Outcome {
        let mut out = Outcome::default();
        let shot = selection.shot();
        let Some(shot) = shot.and_then(|shot| project.storyboard.shot(shot)) else {
            let why = match selection.owner() {
                Some(Owner::Cue(_)) => "A Cue has no Set",
                _ => Panel::SetViewport.empty_heading(),
            };
            ui.centered_and_justified(|ui| ui.heading(why));
            return out;
        };
        let mut set = match project.resolved_set(shot.id) {
            Ok(set) => set,
            Err(error) => {
                ui.centered_and_justified(|ui| undrawn(ui, &error));
                return out;
            }
        };
        self.files.want(&set);
        let draft = self.draft.take().filter(|(of, _)| *of == shot.id);
        let mut draft = draft.map(|(_, path)| path);
        let project_path = &shot.set.camera;
        let mut playhead = self.playhead(shot.id);
        if !self.strip.is_dragged() {
            // A drag of the handles says in each frame anew how far it is.
            draft = draft.filter(|_| !settled && !self.handles.are_held());
            // Another client may have made it shorter.
            playhead = playhead.min(strip::length(draft.as_ref().unwrap_or(project_path), clip));
        }
        let path = draft.clone().unwrap_or_else(|| project_path.clone());
        let part = selection.part_of(shot.id);
        let item = part.and_then(|part| match part {
            SetPart::Item(item) => Some(item),
            SetPart::Environment => None,
        });
        // As the project has it.
        let kept = item.and_then(|item| Arranged::of(&set, item));
        self.toolbar(ui, project, &path, playhead);
        let gap = ui.spacing().item_spacing.y;
        let under = strip::HEIGHT + ui.spacing().interact_size.y + 2.0 * gap;
        let height = (ui.available_height() - under).max(0.0);
        let (_, whole) = ui.allocate_space(vec2(ui.available_width(), height));
        let area = match self.without_list {
            true => {
                self.list.focus_on(None);
                whole
            }
            false => {
                let (beside, area) = whole.split_left_right_at_x(whole.left() + list::width(whole));
                let beside = beside.with_max_x(beside.right() - gap);
                let asked = self.listed(ui, beside, self.shown(id, project, shot, part));
                self.take(asked, shot.id, &mut out);
                area
            }
        };
        let picture_id = ui.make_persistent_id("the picture of the Set");
        let response = ui.interact(area, picture_id, Sense::click_and_drag());
        let shown = self.shown(id, project, shot, part);
        let camera = path.at(playhead);
        let format = project.primary_format;
        let (eye, view, seen) = self.looks(area, &camera, format);
        // A drag says in each frame anew how far it is here too.
        self.arranged = (self.arranged)
            .filter(|(of, _)| Some(*of) == item && !settled && !self.handles.are_held());
        if let Some((by, kept)) = self.arranged.map(|(_, by)| by).zip(kept) {
            kept.moved(by).show_in(&mut set);
        }
        let held = part.and_then(|part| set_parts::find(project, shot.id, part));
        let is_open = held.is_some_and(|held| held.is_open(shown.scope));
        let now = item.and_then(|item| Arranged::of(&set, item));
        let movable = match part {
            Some(_) => now.filter(|_| is_open).map(|now| now.to),
            None => (!self.through_the_lens).then_some(Movable::Camera(camera)),
        };
        let handled = self.directed(ui, (&response, seen), &view, (item, movable));
        let mut change = None;
        if let Handled::Dragged(by) | Handled::Dropped(by) = handled {
            let is_dropped = matches!(handled, Handled::Dropped(_));
            if let Some(kept) = kept {
                let now = kept.moved(by);
                now.show_in(&mut set);
                self.arranged = Some((kept.item, by));
                if is_dropped {
                    out.arranges(now.command(id, &kept.to));
                    self.notice = None;
                }
            } else if let Movable::Camera(camera) = by.of(Movable::Camera(camera)) {
                change = filmed(&path, playhead, camera, is_dropped);
            }
        }
        let on = Pointed {
            response: &response,
            picture: seen,
            shown,
            screen,
        };
        let is_clicked = handled == Handled::No && !self.abandoned && response.clicked();
        let piece = kept.filter(|kept| is_open && matches!(kept.to, Movable::SetPiece(_)));
        self.arrange(ui, on, is_clicked, (piece, &camera), &mut out);
        let view_of = SetView {
            set: ResolvedSet {
                camera: change.as_ref().map_or(path, |change| change.path.clone()),
                ..set
            },
            time: playhead,
            format,
            eye,
            selected: item,
        };
        picture(ui, (area, seen), &view_of, screen, &self.files);
        if let (Some(held), Some(now), false) = (held, now, is_open) {
            let asked = arrange::offers(ui, seen, &view, shown, held, now.to.position());
            self.take(asked, shot.id, &mut out);
        }
        if movable.is_some() {
            self.handles.draw(ui, seen);
        }
        if piece.is_some() {
            self.grip = arrange::grips(ui, seen, self.grip);
        }
        described(ui, &response, shot, &eye);

        let path = match self.strip.is_dragged() {
            true => project_path,
            false => &view_of.set.camera,
        };
        let was_dragged = self.strip.is_dragged();
        let strip = (self.strip).show(ui, path, clip, playhead, project.edit_rate);
        if strip.refused.is_some() {
            self.notice = strip.refused;
        } else if strip.change.is_some() || strip.playhead != playhead || change.is_some() {
            self.notice = None;
        }
        change = strip.change.or(change);
        if was_dragged && !self.strip.is_dragged() {
            // Given up, or dropped where it can't be.
            draft = None;
        }
        let of = (project, shot.id);
        let notice = self.notice.as_deref();
        let row = controls::show(ui, &mut self.form, of, path, strip.playhead, notice);
        change = row.change.or(change);
        self.playhead = Some((shot.id, row.playhead.unwrap_or(strip.playhead)));
        let (path, edit) = change.map_or((draft, None), |to| (Some(to.path), to.edit));
        self.draft = path.map(|path| (shot.id, path));
        out.camera = edit;
        out
    }

    /// From where the Set is looked at, and the part of `area` that shows it.
    fn looks(&self, area: Rect, camera: &Camera, format: Format) -> (Eye, View, Rect) {
        if self.through_the_lens {
            let view = View::through(camera, format);
            return (Eye::Lens, view, letterboxed(area, format));
        }
        let size = area.size().max(Vec2::splat(1.0));
        let view = View::outside(&self.orbit, f64::from(size.x / size.y));
        (Eye::Outside(self.orbit), view, area)
    }

    /// What the list and the menus are drawn from.
    fn shown<'a>(
        &self,
        id: ProjectId,
        project: &'a Project,
        shot: &'a Shot,
        selected: Option<SetPart>,
    ) -> Shown<'a> {
        Shown {
            id,
            project,
            shot,
            scope: self.scope(project, shot.id),
            selected,
        }
    }

    /// Draws the list of what is in the Set in `area`.
    fn listed(&mut self, ui: &mut Ui, area: Rect, shown: Shown<'_>) -> Asked {
        let mut inside = ui.new_child(egui::UiBuilder::new().id_salt("list").max_rect(area));
        inside.shrink_clip_rect(area);
        self.list.show(&mut inside, shown)
    }

    /// Does what was `asked` for about the Set of `shot`.
    fn take(&mut self, asked: Asked, shot: ShotId, out: &mut Outcome) {
        if let Some(scope) = asked.scope {
            self.set_scope(scope);
        }
        self.put = asked.put.or(self.put);
        out.arranges(asked.command);
        let select = asked.select.map(|part| Selection::InSet { shot, part });
        out.select = select.or(out.select);
    }

    fn toolbar(&mut self, ui: &mut Ui, project: &Project, path: &CameraPath, playhead: Rational) {
        ui.horizontal(|ui| {
            for (lens, name, about) in [(false, "Outside", OUTSIDE), (true, "Lens", LENS)] {
                let choice = ui.selectable_label(self.through_the_lens == lens, name);
                if choice.on_hover_text(about).clicked() {
                    self.through_the_lens = lens;
                }
            }
            let moved = !self.through_the_lens && self.orbit != Orbit::default();
            let reset = egui::Button::new("Reset view");
            if ui.add_enabled(moved, reset).clicked() {
                self.orbit = Orbit::default();
            }
            let list = ui.selectable_label(!self.without_list, "List");
            if list.on_hover_text("What is in the Set, by name").clicked() {
                self.without_list = !self.without_list;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let camera = path.at(playhead);
                let lens = (camera.focal_length.value() * 10.0).round() / 10.0;
                let at = timecode::format(playhead, project.edit_rate);
                ui.monospace(format!("{at}  {lens} mm"));
            });
        });
    }

    /// Lets the pointer take what `movable` is by its handles in `seen`, the part of
    /// `picture` that shows `view`, and otherwise the view from outside itself.
    fn directed(
        &mut self,
        ui: &Ui,
        (picture, seen): (&Response, Rect),
        view: &View,
        (item, movable): (Option<SetItemId>, Option<Movable>),
    ) -> Handled {
        let escaped = self.handles.are_held()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        // It may be gone, or somebody else's now.
        let is_lost = movable.is_none() || self.handles.of() != item;
        let given_up = self.handles.are_held() && (escaped || is_lost);
        if escaped || is_lost {
            self.handles = Handles::default();
        }
        self.abandoned = (self.abandoned || given_up) && ui.input(|input| input.pointer.any_down());
        // Without anything to hold that is in sight there are none.
        let movable =
            movable.filter(|it| self.handles.are_held() || view.seen(it.position()).is_some());
        let handled = match movable {
            Some(held) => (self.handles).show(ui, (picture, seen), view, (item, &held), self.grip),
            None => Handled::No,
        };
        if !self.through_the_lens {
            // What is left of a drag given up does nothing else.
            self.fly(ui, picture, handled == Handled::No && !self.abandoned);
        }
        handled
    }

    /// Takes the view from outside where the pointer or the keyboard says.
    /// `is_free` is whether the pointer's first button is for that.
    fn fly(&mut self, ui: &Ui, response: &Response, is_free: bool) {
        let side = response.rect.size().min_elem().max(1.0);
        let turn =
            |orbit: Orbit, by: Vec2| orbit.turned(-f64::from(by.x) * TURN, f64::from(by.y) * TURN);
        // The world goes with the pointer, so the eye goes the other way.
        let go =
            |orbit: Orbit, by: Vec2| orbit.moved(f64::from(-by.x / side), f64::from(by.y / side));
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        let by = response.drag_delta();
        if response.dragged_by(PointerButton::Primary) && is_free {
            self.orbit = match ui.input(|input| input.modifiers.shift) {
                true => go(self.orbit, by),
                false => turn(self.orbit, by),
            };
        } else if response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Middle)
        {
            self.orbit = go(self.orbit, by);
        }
        if response.hovered() {
            let (scrolled, pinched) =
                ui.input(|input| (input.smooth_scroll_delta().y, input.zoom_delta()));
            let factor = f64::from(pinched) * (f64::from(scrolled) / 200.0).exp();
            self.orbit = self.orbit.nearer(factor);
        }
        if !response.has_focus() {
            return;
        }
        let arrows = EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            ..EventFilter::default()
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
        let (by, shift, nearer) = ui.input(|input| {
            let pressed = |key| f32::from(u8::from(input.key_pressed(key)));
            let right = pressed(Key::ArrowRight) - pressed(Key::ArrowLeft);
            let down = pressed(Key::ArrowDown) - pressed(Key::ArrowUp);
            let nearer = pressed(Key::Plus) + pressed(Key::Equals) - pressed(Key::Minus);
            (vec2(right, down) * PRESS, input.modifiers.shift, nearer)
        });
        if by != Vec2::ZERO {
            // An arrow says where the eye goes, not the world.
            self.orbit = match shift {
                true => go(self.orbit, -by),
                false => turn(self.orbit, -by),
            };
        }
        self.orbit = self.orbit.nearer(STEP.powf(f64::from(nearer)));
    }
}

/// `path` with `camera` in it at `playhead`, for good or for as long as a drag goes on.
fn filmed(path: &CameraPath, playhead: Rational, camera: Camera, for_good: bool) -> Option<Change> {
    let key = CameraKey {
        time: playhead,
        camera,
    };
    // Only a path with as many keys as there may be takes no other.
    let path = path.with(key).ok()?;
    Some(match for_good {
        true => Change::set(path),
        false => Change::meanwhile(path),
    })
}

/// Draws `view` in the part `at` of `area`, or says why it can't be, or something in
/// it.
fn picture(
    ui: &mut Ui,
    (area, at): (Rect, Rect),
    view: &SetView,
    screen: &mut Screen,
    files: &Files,
) {
    let pixels = (at.size() * ui.ctx().pixels_per_point()).round();
    if pixels.x < 1.0 || pixels.y < 1.0 {
        return;
    }
    ui.painter().rect_filled(area, 0.0, Color32::BLACK);
    let size = (pixels.x as u32, pixels.y as u32);
    match screen.show(view, size, |blob| files.at(blob), ui.ctx()) {
        Ok(texture) => {
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(texture, at, whole, Color32::WHITE);
            notes(ui, at, &view.set, screen);
        }
        Err(error) => {
            let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(area));
            inside.centered_and_justified(|ui| undrawn(ui, &error));
        }
    }
}

/// Says why there is no picture.
fn undrawn(ui: &mut Ui, error: &dyn std::error::Error) -> Response {
    let colour = legible::error(ui.visuals());
    ui.colored_label(colour, format!("The Set can't be drawn: {error}"))
}

/// Names in the picture's corner what of `set` can't be shown, and why, and says if
/// nothing lights it.
fn notes(ui: &mut Ui, picture: Rect, set: &ResolvedSet, screen: &Screen) {
    let refused = |what: &str, state: &DrawState| match state {
        DrawState::Refused(why) => Some(format!("{what} can't be shown: {why}")),
        DrawState::Waiting | DrawState::Drawn => None,
    };
    let pieces = screen.drawn();
    let pieces = pieces.filter_map(|(placed, state)| refused(&placed.piece.name, state));
    let environment = screen.environment();
    let environment = environment.and_then(|state| refused("The environment", state));
    let room = picture.shrink(ui.spacing().item_spacing.x);
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(room));
    inside.shrink_clip_rect(room);
    let mut note = |line: &str, colour| {
        let behind = inside.visuals().panel_fill;
        let text = RichText::new(line).color(colour).background_color(behind);
        // The pointer works the view here as everywhere else.
        inside.add(egui::Label::new(text).selectable(false));
    };
    for line in pieces.chain(environment) {
        note(&line, legible::error(ui.visuals()));
    }
    // Without anything in it there is nothing to light.
    if !set.is_lit() && !set.set_pieces.is_empty() {
        note(UNLIT, ui.visuals().text_color());
    }
}

/// Says what the picture is.
fn described(ui: &Ui, picture: &Response, shot: &Shot, eye: &Eye) {
    let name = match eye {
        Eye::Lens => format!("What the camera of {} films", shot.name),
        Eye::Outside(_) => format!("The Set of {} from outside", shot.name),
    };
    picture.widget_info(|| WidgetInfo::labeled(egui::Role::Image, ui.is_enabled(), name.clone()));
    if picture.has_focus() {
        let stroke = ui.visuals().selection.stroke;
        let kind = egui::StrokeKind::Inside;
        ui.painter().rect_stroke(picture.rect, 0.0, stroke, kind);
    }
}
