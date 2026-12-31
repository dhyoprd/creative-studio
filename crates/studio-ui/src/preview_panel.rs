//! The Preview Viewport panel: the picture of what plays, or its waveform if it
//! has none, above the transport.

use egui::{Rect, Role, Sense, Ui, WidgetInfo};
use studio_core::{
    AssetId, EditRate, FrameStreamId, ListeningVolume, Owner, Project, Rational, SilentReason,
    TimeRange,
};

use crate::listening::Listening;
use crate::playback::{PlaybackUi, Sound};
use crate::ruler::{self, Scale};
use crate::snap::{frame, seconds};
use crate::transport;
use crate::viewport::{Previews, Viewport};
use crate::waveform::WaveformView;
use crate::words::{ended, media_name};

/// What the panel is drawn from.
pub(crate) struct Shown<'a> {
    pub(crate) project: &'a Project,
    /// The selected Shot or Cue, whose Previews show while its Run goes on.
    pub(crate) owner: Option<Owner>,
    pub(crate) playback: &'a PlaybackUi,
    pub(crate) previews: &'a Previews,
    pub(crate) listening: Listening,
}

/// What the user asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Ask {
    Transport(transport::Ask),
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
        owner,
        playback,
        previews,
        listening,
    } = *shown;
    let held = |stream: &FrameStreamId| viewport.is_showing(*stream);
    let running = playback.stream().filter(held);
    let live = owner.and_then(|owner| previews.live(owner));
    let over = playback.ended_stream().filter(held);
    let preview = owner.and_then(|owner| previews.of(owner));
    let stream = running.or(live).or(over).or(preview);

    let at = match running {
        Some(stream) if playback.is_playing() => viewport.showing_at(stream),
        _ => None,
    };
    let at = at.unwrap_or(playback.position());
    let length = playback.length(project).filter(|&l| l > Rational::ZERO);
    let mut ask = None;
    if let Some(length) = length {
        let asked = transport::show(
            ui,
            &transport::Shown {
                is_playing: playback.is_playing(),
                is_looping: playback.is_looping(),
                position: at,
                length,
                rate: project.edit_rate,
                silence: silence(project, playback, listening),
                listening,
            },
        );
        ask = asked.map(Ask::Transport);
    }
    // While a Run goes on, what it makes is what to watch.
    let is_watching = running.is_none() && live.is_some();
    match playback.heard_alone(project).zip(length) {
        Some((sound, length)) if !is_watching => {
            let source = playback.source();
            let shown = Heard {
                name: source.map_or_else(String::new, |source| media_name(project, source)),
                sound: sound.id,
                at,
                last: playback.last_frame(project).unwrap_or(Rational::ZERO),
                length,
                rate: project.edit_rate,
            };
            ask.or(heard(ui, &shown, waveform))
        }
        _ => {
            viewport.show(ui, stream, project.primary_format);
            ask
        }
    }
}

/// Why nothing is heard of what plays, although it has sound.
fn silence(project: &Project, playback: &PlaybackUi, listening: Listening) -> Option<String> {
    let sound = playback.sound(project)?;
    let why = match (sound, playback.silence()) {
        (Sound::Unreadable { note }, _) => note,
        (_, Some(SilentReason::NoOutput { reason })) => reason,
        (_, Some(SilentReason::Headless)) => "this engine plays no sound",
        _ if listening.is_muted => "it is muted",
        _ if listening.volume == ListeningVolume::SILENT => "the volume is at zero",
        _ => return None,
    };
    Some(format!("Nothing is heard: {}", ended(why)))
}

/// What plays without a picture.
struct Heard {
    name: String,
    sound: AssetId,
    /// Where it is, out of its whole length.
    at: Rational,
    last: Rational,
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
        last,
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
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    let to = response.interact_pointer_pos()?;
    let to = scale.at(to.x).clamp(0.0, seconds(length));
    let to = frame(to, rate)?.min(last);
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
