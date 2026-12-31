//! The transport under the Preview Viewport's picture: play and pause, loop,
//! where playback is, and how loud the user listens. It draws what it is given
//! and hands back what the user asked for.

use egui::{Align, Layout, Response, RichText, Role, Slider, Ui, WidgetInfo};
use studio_core::{EditRate, ListeningVolume, Rational};

use crate::legible;
use crate::listening::Listening;
use crate::timecode;

/// What the transport shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shown {
    pub(crate) is_playing: bool,
    pub(crate) is_looping: bool,
    pub(crate) position: Rational,
    pub(crate) length: Rational,
    pub(crate) rate: EditRate,
    /// Why nothing is heard of what has sound.
    pub(crate) silence: Option<String>,
    pub(crate) listening: Listening,
}

/// What one frame of the transport asks for.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Outcome {
    /// Play what is paused or over, or pause what plays.
    pub(crate) toggle: bool,
    pub(crate) looping: Option<bool>,
    pub(crate) listening: Option<Listening>,
}

/// Draws the transport along the bottom of `ui`, which has the rest left.
pub(crate) fn show(ui: &mut Ui, shown: &Shown) -> Outcome {
    let mut out = Outcome::default();
    egui::Panel::bottom(ui.make_persistent_id("transport"))
        .resizable(false)
        .show(ui, |ui| {
            if let Some(silence) = &shown.silence {
                let colour = legible::warning(ui.visuals());
                ui.label(RichText::new(silence).color(colour));
            }
            ui.horizontal(|ui| {
                controls(ui, shown, &mut out);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    out.listening = listening(ui, shown.listening);
                });
            });
        });
    out
}

fn controls(ui: &mut Ui, shown: &Shown, out: &mut Outcome) {
    let (play, does) = match shown.is_playing {
        true => ("Pause", "Pause (Space)"),
        false => ("Play", "Play (Space)"),
    };
    out.toggle = ui.button(play).on_hover_text(does).clicked();
    let looping = switch(ui, "Loop", shown.is_looping);
    let looping = looping.on_hover_text("Start over at the end");
    out.looping = looping.clicked().then_some(!shown.is_looping);
    let at = |time| timecode::format(time, shown.rate);
    ui.label(at(shown.position));
    ui.weak(format!("of {}", at(shown.length)));
}

/// The volume and whether it is muted, if the user changed them. Drawn from
/// the right.
fn listening(ui: &mut Ui, now: Listening) -> Option<Listening> {
    let mut changed = None;
    let mut percent = u8::from(now.volume);
    ui.spacing_mut().slider_width = 80.0;
    let slider = ui.add(Slider::new(&mut percent, 0..=100).show_value(false));
    let label = "Listening volume";
    slider.widget_info(|| WidgetInfo::slider(true, f64::from(percent), label));
    if slider.changed()
        && let Ok(volume) = ListeningVolume::new(percent)
    {
        // Whoever turns it up wants to hear it.
        changed = Some(Listening {
            volume,
            is_muted: false,
        });
    }
    slider.on_hover_text(format!(
        "{label}, {percent} %. It is yours, and changes no project and no Export"
    ));
    if switch(ui, "Mute", now.is_muted).clicked() {
        changed = Some(Listening {
            is_muted: !now.is_muted,
            ..now
        });
    }
    changed
}

/// A button that stays down while `is_on`.
fn switch(ui: &mut Ui, text: &str, is_on: bool) -> Response {
    let response = ui.add(egui::Button::new(text).selected(is_on));
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_on, text));
    response
}
