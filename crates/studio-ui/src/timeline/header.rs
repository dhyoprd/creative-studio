//! The column beside the lanes, which doesn't scroll sideways: what each Track
//! is called, and how an audio Track sounds.

use egui::{Align, Button, DragValue, Layout, Role, Sense, Ui, UiBuilder, WidgetInfo, vec2};
use studio_core::{Gain, Pan, Project, SoundLayout, Track, TrackKind, TrackSound};

use super::dials::Dials;
use super::{Edit, Outcome, TrackSoundChange, height, rows, track_name};
use crate::decibels;
use crate::selection::Selection;

/// How wide it is, in points, and with audio Tracks, which have controls.
const NAMES: f32 = 64.0;
const CONTROLS: f32 = 168.0;

/// Draws it for `project`.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    selection: Selection,
    dials: &mut Dials,
    out: &mut Outcome,
) {
    let mut kinds = project.timeline.tracks.iter().map(|track| track.kind);
    let width = match kinds.any(TrackKind::is_audio) {
        true => CONTROLS,
        false => NAMES,
    };
    let (area, _) = ui.allocate_exact_size(vec2(width, height(project)), Sense::hover());
    for (track, lane) in rows(project, area) {
        let name = track_name(project, track.id);
        match track.kind {
            TrackKind::Video => {
                ui.put(lane.area, egui::Label::new(name));
            }
            TrackKind::Audio(sound) => {
                let room = lane.area.shrink2(vec2(4.0, 6.0));
                let mut ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(room)
                        .id_salt(track.id)
                        .layout(Layout::top_down(Align::Min)),
                );
                ui.shrink_clip_rect(lane.area);
                controls(&mut ui, track, &name, sound, selection, dials, out);
            }
        }
    }
}

/// The name of an audio Track, which selects it, whether it is muted, and its
/// gain and pan.
fn controls(
    ui: &mut Ui,
    track: &Track,
    name: &str,
    sound: TrackSound,
    selection: Selection,
    dials: &mut Dials,
    out: &mut Outcome,
) {
    let id = track.id;
    let mut change = TrackSoundChange::default();
    ui.spacing_mut().item_spacing = vec2(4.0, 6.0);
    ui.horizontal(|ui| {
        let shown = match sound.layout {
            SoundLayout::Mono => format!("{name} · Mono"),
            SoundLayout::Stereo => name.to_owned(),
        };
        let is_selected = selection == Selection::Track(id);
        let button = Button::new(&shown).frame_when_inactive(false);
        let button = ui.add(button.selected(is_selected));
        button.widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, &shown));
        if button.clicked() {
            out.select = Some(Selection::Track(id));
            out.focused = true;
        }
        let mute = ui.add(Button::new("Mute").selected(sound.muted));
        let label = format!("Mute {name}");
        mute.widget_info(|| WidgetInfo::selected(Role::Button, true, sound.muted, &label));
        if mute.clicked() {
            change.muted = Some(!sound.muted);
        }
    });
    ui.horizontal(|ui| {
        let gain = sound.gain.decibels();
        let gain = dials.show(
            ui,
            &format!("Gain of {name}"),
            gain,
            |gain| {
                DragValue::new(gain)
                    .range(Gain::LOWEST.decibels()..=Gain::HIGHEST.decibels())
                    .speed(0.1)
                    .max_decimals(2)
                    .custom_formatter(|gain, _| decibels::gain(decibels::nearest(gain)))
            },
            |text| decibels::parse_gain(text).map(Gain::decibels),
        );
        change.gain = read(gain, out).map(decibels::nearest);
        let percent = |pan: Pan| f64::from(i32::from(pan));
        let nearest = |percent: f64| Pan::new(percent.round() as i32).unwrap_or_default();
        let pan = dials.show(
            ui,
            &format!("Pan of {name}"),
            percent(sound.pan),
            |pan| {
                DragValue::new(pan)
                    .range(percent(Pan::LEFT)..=percent(Pan::RIGHT))
                    .speed(1.0)
                    .max_decimals(0)
                    .custom_formatter(move |pan, _| decibels::pan(nearest(pan)))
            },
            |text| decibels::parse_pan(text).map(percent),
        );
        change.pan = read(pan, out).map(nearest);
    });
    if change != TrackSoundChange::default() {
        out.edits.push(Edit::TrackSound { track: id, change });
    }
}

/// What was asked for, if it could be read. Why not goes to `out`.
fn read(asked: Option<Result<f64, String>>, out: &mut Outcome) -> Option<f64> {
    match asked? {
        Ok(asked) => Some(asked),
        Err(why) => {
            out.refused = Some(why);
            None
        }
    }
}
