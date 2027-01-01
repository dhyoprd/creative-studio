//! The Set Viewport: the Set of the selected Shot, from outside or through the
//! lens of its virtual camera, over a strip of Shot-local time to scrub. It is drawn
//! from the project this window shows, so an edit, an undo or another
//! client's change is seen as everywhere else. Where it is looked at from is
//! UI state and goes through no API.

mod clip;
mod controls;
mod edit;
mod files;
mod gizmo;
mod screen;
mod strip;

use egui::{
    Align, Color32, EventFilter, Key, Layout, Modifiers, PointerButton, Rect, Response, RichText,
    Sense, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use studio_core::{CameraKey, CameraPath, Owner, Project, Rational, ResolvedSet, Shot, ShotId};
use studio_render::{DrawState, Eye, Orbit, SetView, View};

pub(crate) use clip::longest_fed;
use controls::MoveForm;
use edit::Change;
pub(crate) use edit::Edit;
use files::Files;
use gizmo::{Handled, Handles};
pub(crate) use screen::Screen;
use strip::Strip;

use crate::legible;
use crate::viewport::letterboxed;
use crate::{Panel, timecode};

/// How far a press of an arrow key turns the view from outside, in points of
/// a drag, and how much nearer a press of plus comes.
const PRESS: f32 = 24.0;
const STEP: f64 = 1.2;
/// How many radians a drag over a point turns.
const TURN: f64 = 0.01;

/// How to work the view from outside.
const OUTSIDE: &str = "Drag the camera's handles to move and turn it. Anywhere else, drag to look \
     around, drag with the right button to move, and scroll to come nearer. With the keyboard: \
     the arrows, with Shift to move, and + and \u{2212}.";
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
    /// Whether a drag of a handle was given up whose button is still down.
    abandoned: bool,
    strip: Strip,
    form: MoveForm,
    /// Why what the user tried last on the strip can't be.
    notice: Option<String>,
    /// The Shot's camera as a drag has it, shown until the project does.
    draft: Option<(ShotId, CameraPath)>,
    pub(crate) files: Files,
}

impl SetViewport {
    /// Where its playhead is in `shot`, in seconds from the Shot's start.
    pub(crate) fn playhead(&self, shot: ShotId) -> Rational {
        let put = self.playhead.filter(|(of, _)| *of == shot);
        put.map_or(Rational::ZERO, |(_, time)| time)
    }

    /// Draws the Set of `selected`, or says why there is none, and returns what
    /// the user changed of its camera. `clip` is how long the longest clip is
    /// that the camera feeds, and `settled` is whether the project is
    /// shown with all that was asked for.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selected: Option<Owner>,
        clip: Option<Rational>,
        settled: bool,
        screen: &mut Screen,
    ) -> Option<Edit> {
        let shot = selected.and_then(Owner::shot);
        let Some(shot) = shot.and_then(|shot| project.storyboard.shot(shot)) else {
            let why = match selected {
                Some(Owner::Cue(_)) => "A Cue has no Set",
                _ => Panel::SetViewport.empty_heading(),
            };
            ui.centered_and_justified(|ui| ui.heading(why));
            return None;
        };
        let set = match project.resolved_set(shot.id) {
            Ok(set) => set,
            Err(error) => {
                ui.centered_and_justified(|ui| undrawn(ui, &error));
                return None;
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
        self.toolbar(ui, project, &path, playhead);
        let gap = ui.spacing().item_spacing.y;
        let under = strip::HEIGHT + ui.spacing().interact_size.y + 2.0 * gap;
        let height = (ui.available_height() - under).max(0.0);
        let room = vec2(ui.available_width(), height);
        let (area, response) = ui.allocate_exact_size(room, Sense::click_and_drag());
        let mut change = match self.through_the_lens {
            true => None,
            false => self.directed(ui, &response, &path, playhead),
        };
        let view = SetView {
            set: ResolvedSet {
                camera: change.as_ref().map_or(path, |change| change.path.clone()),
                ..set
            },
            time: playhead,
            format: project.primary_format,
            eye: match self.through_the_lens {
                true => Eye::Lens,
                false => Eye::Outside(self.orbit),
            },
        };
        picture(ui, area, &view, screen, &self.files);
        if !self.through_the_lens {
            self.handles.draw(ui, area);
        }
        described(ui, &response, shot, &view.eye);

        let path = match self.strip.is_dragged() {
            true => project_path,
            false => &view.set.camera,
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
        edit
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
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let camera = path.at(playhead);
                let lens = (camera.focal_length.value() * 10.0).round() / 10.0;
                let at = timecode::format(playhead, project.edit_rate);
                ui.monospace(format!("{at}  {lens} mm"));
            });
        });
    }

    /// Lets the pointer take the camera by its handles in the view from
    /// outside, and the view with it otherwise.
    fn directed(
        &mut self,
        ui: &Ui,
        picture: &Response,
        path: &CameraPath,
        playhead: Rational,
    ) -> Option<Change> {
        let escaped = self.handles.are_held()
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        if escaped {
            self.handles = Handles::default();
        }
        self.abandoned = (self.abandoned || escaped) && ui.input(|input| input.pointer.any_down());
        let size = picture.rect.size().max(Vec2::splat(1.0));
        let view = View::outside(&self.orbit, f64::from(size.x / size.y));
        let handled = self.handles.show(ui, picture, &view, &path.at(playhead));
        // What is left of a drag given up does nothing else.
        self.fly(ui, picture, handled == Handled::No && !self.abandoned);
        let (camera, dropped) = match handled {
            Handled::No | Handled::Over => return None,
            Handled::Dragged(camera) => (camera, false),
            Handled::Dropped(camera) => (camera, true),
        };
        let key = CameraKey {
            time: playhead,
            camera,
        };
        // Only a path with as many keys as there may be takes no other.
        let path = path.with(key).ok()?;
        Some(match dropped {
            true => Change::set(path),
            false => Change::meanwhile(path),
        })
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

/// Draws `view` in `area`, or says why it can't be, or something in it.
fn picture(ui: &mut Ui, area: Rect, view: &SetView, screen: &mut Screen, files: &Files) {
    let at = match view.eye {
        Eye::Lens => letterboxed(area, view.format),
        Eye::Outside(_) => area,
    };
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
