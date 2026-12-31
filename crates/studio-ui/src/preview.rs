//! The Preview Viewport panel: the picture of what plays, or its waveform if it
//! has none, above the transport.

use egui::{Rect, Role, Sense, Ui, WidgetInfo};
use studio_core::{
    AssetId, EditRate, FrameStreamId, Project, Rational, ShotId, SilentReason, TimeRange,
};

use crate::listening::Listening;
use crate::playback::PlaybackUi;
use crate::ruler::{self, Scale};
use crate::snap::{frame, seconds};
use crate::transport;
use crate::viewport::{Previews, Viewport};
use crate::waveform::WaveformView;
use crate::words::media_name;

/// What the panel is drawn from.
pub(crate) struct Shown<'a> {
    pub(crate) project: &'a Project,
    /// The selected Shot, whose Previews show while its Run goes on.
    pub(crate) shot: Option<ShotId>,
    pub(crate) playback: &'a PlaybackUi,
    pub(crate) previews: &'a Previews,
    pub(crate) listening: Listening,
}

/// What the user asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ask {
    /// Play what is paused or over, or pause what plays.
    Toggle,
    Loop(bool),
    Listen(Listening),
    /// Go there, and play on if it plays.
    Seek(Rational),
    /// Go there and stay.
    Scrub(Rational),
}

pub(crate) fn show(
    ui: &mut Ui,
    shown: &Shown<'_>,
    viewport: &mut Viewport,
    waveform: &mut WaveformView,
) -> Option<Ask> {
    let Shown {
        project,
        shot,
        playback,
        previews,
        listening,
    } = *shown;
    let held = |stream: &FrameStreamId| viewport.is_showing(*stream);
    let running = playback.stream().filter(held);
    let live = shot.and_then(|shot| previews.live(shot));
    let ended = playback.ended_stream().filter(held);
    let preview = shot.and_then(|shot| previews.of(shot));
    let stream = running.or(live).or(ended).or(preview);

    let at = match running {
        Some(stream) if playback.is_playing() => viewport.showing_at(stream),
        _ => None,
    };
    let at = at.unwrap_or(playback.position());
    let length = playback.length(project).filter(|&l| l > Rational::ZERO);
    let mut ask = None;
    if let Some(length) = length {
        let outcome = transport::show(
            ui,
            &transport::Shown {
                is_playing: playback.is_playing(),
                is_looping: playback.is_looping(),
                position: at,
                length,
                rate: project.edit_rate,
                silence: playback.silence().map(why_silent),
                listening,
            },
        );
        let looping = outcome.looping.map(Ask::Loop);
        let listening = outcome.listening.map(Ask::Listen);
        ask = outcome.toggle.then_some(Ask::Toggle);
        ask = ask.or(looping).or(listening);
    }
    // While a Run goes on, what it makes is what to watch.
    let is_watching = running.is_none() && live.is_some();
    match playback.heard_alone(project).zip(length) {
        Some((sound, length)) if !is_watching => {
            let name = playback.media().map(|media| media_name(project, media));
            let name = name.unwrap_or_else(|| sound.name.clone());
            let room = Heard {
                name,
                sound: sound.id,
                at,
                length,
                rate: project.edit_rate,
            };
            ask.or(heard(ui, &room, waveform))
        }
        _ => {
            viewport.show(ui, stream, project.primary_format);
            ask
        }
    }
}

fn why_silent(reason: &SilentReason) -> String {
    let why = match reason {
        SilentReason::Headless => "this engine plays no sound",
        SilentReason::NoOutput { reason } => reason,
    };
    format!("Nothing is heard: {why}.")
}

/// What plays without a picture.
struct Heard {
    name: String,
    sound: AssetId,
    /// Where it is, out of its whole length.
    at: Rational,
    length: Rational,
    rate: EditRate,
}

/// The waveform in the room `ui` has, with the playhead on it. Returns where
/// the user wants to go.
fn heard(ui: &mut Ui, shown: &Heard, waveform: &mut WaveformView) -> Option<Ask> {
    let Heard {
        ref name,
        sound,
        at,
        length,
        rate,
    } = *shown;
    // The keyboard goes about it by the panel's own keys, which a widget that
    // has the focus would take away.
    let sense = Sense::click_and_drag() - Sense::FOCUSABLE;
    let (room, response) = ui.allocate_exact_size(ui.available_size(), sense);
    ui.painter()
        .rect_filled(room, 0.0, ui.visuals().extreme_bg_color);
    let range = TimeRange {
        start: Rational::ZERO,
        end: length,
    };
    waveform.show(ui, room, sound, range);
    let scale = Scale {
        left: room.left(),
        pixels_per_second: (f64::from(room.width()) / seconds(length)) as f32,
    };
    ruler::playhead(ui, scale.x(at), room.top(), room.bottom());
    title(ui, room, name);

    let label = format!("Waveform of {name}");
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Slider, true, &label);
        info.value = Some(seconds(at));
        info
    });
    let to = response.interact_pointer_pos()?;
    let to = scale.at(to.x).clamp(0.0, seconds(length));
    let to = frame(to, rate)?;
    let is_new = to != at;
    if response.clicked() {
        Some(Ask::Seek(to))
    } else {
        (response.dragged() && is_new).then_some(Ask::Scrub(to))
    }
}

fn title(ui: &Ui, room: Rect, name: &str) {
    ui.painter().text(
        room.left_top() + egui::vec2(6.0, 4.0),
        egui::Align2::LEFT_TOP,
        name,
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    );
}
