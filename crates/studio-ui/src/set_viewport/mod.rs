//! The Set Viewport: the virtual camera of the selected Shot, from outside or
//! through its lens, over a strip of Shot-local time to scrub. It is drawn
//! from the project this window shows, so an edit, an undo or another
//! client's change is seen as everywhere else. Where it is looked at from is
//! UI state and goes through no API.

mod screen;
mod strip;

use egui::{
    Align, Color32, EventFilter, Key, Layout, PointerButton, Rect, Response, Sense, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use studio_core::{Project, Rational, Shot, ShotId};
use studio_render::{Eye, Orbit, SetView};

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

/// From where the Shot's Set is looked at, and when.
#[derive(Debug, Default)]
pub(crate) struct SetViewport {
    through_the_lens: bool,
    orbit: Orbit,
    /// The Shot its playhead was last put in, and where, in seconds from the
    /// Shot's start.
    playhead: Option<(ShotId, Rational)>,
}

impl SetViewport {
    /// Draws the Set of `selected`, or says that no Shot is.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        selected: Option<ShotId>,
        screen: &mut Screen,
    ) {
        let Some(shot) = selected.and_then(|shot| project.storyboard.shot(shot)) else {
            ui.centered_and_justified(|ui| ui.heading(Panel::SetViewport.empty_heading()));
            return;
        };
        let camera = &shot.set.camera;
        let put = self.playhead.filter(|(of, _)| *of == shot.id);
        let playhead = put.map_or(Rational::ZERO, |(_, time)| time);
        // Another client may have made it shorter.
        let playhead = playhead.min(strip::length(camera));
        self.toolbar(ui, project, shot, playhead);
        let gap = ui.spacing().item_spacing.y;
        let height = (ui.available_height() - strip::HEIGHT - gap).max(0.0);
        let room = vec2(ui.available_width(), height);
        let (area, response) = ui.allocate_exact_size(room, Sense::click_and_drag());
        if !self.through_the_lens {
            self.fly(ui, &response);
        }
        let view = SetView {
            camera: camera.clone(),
            time: playhead,
            format: project.primary_format,
            eye: match self.through_the_lens {
                true => Eye::Lens,
                false => Eye::Outside(self.orbit),
            },
        };
        picture(ui, area, &view, screen);
        described(ui, response, shot, &view.eye);
        let playhead = strip::show(ui, camera, playhead, project.edit_rate);
        self.playhead = Some((shot.id, playhead));
    }

    fn toolbar(&mut self, ui: &mut Ui, project: &Project, shot: &Shot, playhead: Rational) {
        ui.horizontal(|ui| {
            for (lens, name) in [(false, "Outside"), (true, "Lens")] {
                if (ui.selectable_label(self.through_the_lens == lens, name)).clicked() {
                    self.through_the_lens = lens;
                }
            }
            let moved = !self.through_the_lens && self.orbit != Orbit::default();
            let reset = egui::Button::new("Reset view");
            if ui.add_enabled(moved, reset).clicked() {
                self.orbit = Orbit::default();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let camera = shot.set.camera.at(playhead);
                let lens = (camera.focal_length.value() * 10.0).round() / 10.0;
                let at = timecode::format(playhead, project.edit_rate);
                ui.monospace(format!("{at}  {lens} mm"));
            });
        });
    }

    /// Takes the view from outside where the pointer or the keyboard says.
    fn fly(&mut self, ui: &Ui, response: &Response) {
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
        if response.dragged_by(PointerButton::Primary) {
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

/// Says what the picture is, and how to look around in it.
fn described(ui: &Ui, picture: Response, shot: &Shot, eye: &Eye) {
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
    if let Eye::Outside(_) = eye {
        picture.on_hover_text(
            "Drag to turn, drag with the right button to move, and scroll to come nearer. \
             With the keyboard: the arrows, with Shift to move, and + and \u{2212}.",
        );
    }
}
