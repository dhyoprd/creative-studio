//! The Set Viewport: the virtual camera of the selected Shot, from outside or
//! through its lens, over a strip of Shot-local time to scrub. It is drawn
//! from the project this window shows, so an edit, an undo or another
//! client's change is seen as everywhere else. Where it is looked at from is
//! UI state and goes through no API.

mod edit;
mod gizmo;
mod screen;
mod strip;

use egui::{
    Align, Color32, EventFilter, Key, Layout, Modifiers, PointerButton, Rect, Response, Sense, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};
use studio_core::{CameraKey, CameraPath, Project, Rational, Shot, ShotId};
use studio_render::{Eye, Orbit, SetView, View};

pub(crate) use edit::Edit;
use gizmo::{Handled, Handles};
pub(crate) use screen::Screen;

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
    /// The Shot's camera as a drag has it, shown until the project does.
    draft: Option<(ShotId, CameraPath)>,
}

impl SetViewport {
    /// Draws the Set of `selected`, or says that no Shot is, and returns what
    /// the user changed of its camera. `settled` is whether the project is
    /// shown with all that was asked for.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selected: Option<ShotId>,
        settled: bool,
        screen: &mut Screen,
    ) -> Option<Edit> {
        let Some(shot) = selected.and_then(|shot| project.storyboard.shot(shot)) else {
            ui.centered_and_justified(|ui| ui.heading(Panel::SetViewport.empty_heading()));
            return None;
        };
        let draft = self.draft.take().filter(|(of, _)| *of == shot.id);
        // A drag says in each frame anew how far it is.
        let draft = draft.filter(|_| !settled && !self.handles.are_held());
        let mut path = draft.map_or_else(|| shot.set.camera.clone(), |(_, path)| path);
        let put = self.playhead.filter(|(of, _)| *of == shot.id);
        let playhead = put.map_or(Rational::ZERO, |(_, time)| time);
        // Another client may have made it shorter.
        let playhead = playhead.min(strip::length(&path));
        self.toolbar(ui, project, &path, playhead);
        let gap = ui.spacing().item_spacing.y;
        let height = (ui.available_height() - strip::HEIGHT - gap).max(0.0);
        let room = vec2(ui.available_width(), height);
        let (area, response) = ui.allocate_exact_size(room, Sense::click_and_drag());
        let mut edit = None;
        if !self.through_the_lens {
            (path, edit) = self.directed(ui, &response, path, playhead);
        }
        let view = SetView {
            camera: path,
            time: playhead,
            format: project.primary_format,
            eye: match self.through_the_lens {
                true => Eye::Lens,
                false => Eye::Outside(self.orbit),
            },
        };
        picture(ui, area, &view, screen);
        if !self.through_the_lens {
            self.handles.draw(ui, area);
        }
        described(ui, &response, shot, &view.eye);
        let playhead = strip::show(ui, &view.camera, playhead, project.edit_rate);
        self.playhead = Some((shot.id, playhead));
        if self.handles.are_held() || edit.is_some() || !settled {
            self.draft = Some((shot.id, view.camera));
        }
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
    /// outside, and the view with it otherwise. Returns the path as it is
    /// then, and the edit that a drag makes when it ends.
    fn directed(
        &mut self,
        ui: &Ui,
        picture: &Response,
        path: CameraPath,
        playhead: Rational,
    ) -> (CameraPath, Option<Edit>) {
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
            Handled::No | Handled::Over => return (path, None),
            Handled::Dragged(camera) => (camera, false),
            Handled::Dropped(camera) => (camera, true),
        };
        let key = CameraKey {
            time: playhead,
            camera,
        };
        // Only a path with as many keys as there may be takes no other.
        let Ok(path) = path.with(key) else {
            return (path, None);
        };
        let edit = dropped.then(|| Edit::Set(path.keys().to_vec()));
        (path, edit)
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

/// Draws `view` in `area`, or says why it can't be.
fn picture(ui: &mut Ui, area: Rect, view: &SetView, screen: &mut Screen) {
    let at = match view.eye {
        Eye::Lens => letterboxed(area, view.format),
        Eye::Outside(_) => area,
    };
    let pixels = (at.size() * ui.ctx().pixels_per_point()).round();
    if pixels.x < 1.0 || pixels.y < 1.0 {
        return;
    }
    ui.painter().rect_filled(area, 0.0, Color32::BLACK);
    match screen.show(view, (pixels.x as u32, pixels.y as u32)) {
        Ok(texture) => {
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(texture, at, whole, Color32::WHITE);
        }
        Err(error) => {
            let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(area));
            inside.centered_and_justified(|ui| {
                let colour = legible::error(ui.visuals());
                ui.colored_label(colour, format!("The Set can't be drawn: {error}"))
            });
        }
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
