//! The Inspector's account of the selected Clip or Track: a Clip's times in
//! timecode, the Take it is pinned to, and how either sounds. Its changes are the Timeline's own.

use egui::{Id, RichText, Role, Ui, WidgetInfo};
use studio_core::{
    Clip, ClipId, ClipSoundChange, ClipSource, EditRate, Project, Rational, Shot, SoundLayout,
    TakeId, Track, TrackKind,
};

use super::{InspectorPanel, Outcome};
use crate::drafts::Entry;
use crate::{decibels, timecode, timeline};

impl InspectorPanel {
    /// The selected Clip: where it starts, what stretch of its source it
    /// shows and, for a Shot's, the Take it is pinned to.
    pub(super) fn clip(&mut self, ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
        let shot = match clip.source {
            ClipSource::Shot {
                shot, pinned_take, ..
            } => project
                .storyboard
                .shot(shot)
                .map(|shot| (shot, pinned_take)),
            ClipSource::Asset { .. } => None,
        };
        let name = timeline::source_name(project, &clip.source);
        ui.label(RichText::new(format!("Clip {} · {name}", clip.id)).strong());
        let start = self.time(ui, project, clip.id, "Start", clip.start, out);
        if let Some(start) = start {
            out.timeline.push(timeline::Edit::Move {
                clip: clip.id,
                track: None,
                start,
            });
        }
        let in_point = self.time(ui, project, clip.id, "In", clip.in_point, out);
        let out_point = self.time(ui, project, clip.id, "Out", clip.out_point, out);
        if in_point.is_some() || out_point.is_some() {
            out.timeline.push(timeline::Edit::Trim {
                clip: clip.id,
                in_point: in_point.unwrap_or(clip.in_point),
                out_point: out_point.unwrap_or(clip.out_point),
            });
        }
        if let Some((shot, pinned)) = shot {
            take_menu(ui, shot, clip.id, pinned, out);
        }
        let timeline = &project.timeline;
        let track = (timeline.clip(clip.id)).and_then(|(track, _)| timeline.track(track).ok());
        if track.is_some_and(|track| track.kind.is_audio()) {
            ui.separator();
            self.clip_sound(ui, project, clip, out);
        }
    }

    /// How a Clip on an audio Track sounds.
    fn clip_sound(&mut self, ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
        let sound = clip.sound;
        let mut change = ClipSoundChange::default();
        let id = ui.make_persistent_id(("clip sound", clip.id));
        let gain = decibels::gain(sound.gain);
        change.gain = self.typed(ui, id, ("Gain", "Clip gain"), &gain, out, |text| {
            decibels::parse_gain(text)
        });
        let rate = project.edit_rate;
        let mut length = |name: &str, label: &str, now: Rational| {
            let shown = timecode::length(now, rate);
            self.typed(ui, id, (name, label), &shown, out, |text| {
                parse_length(text, rate)
            })
        };
        change.fade_in = length("Fade in", "Clip fade in", sound.fade_in);
        change.fade_out = length("Fade out", "Clip fade out", sound.fade_out);
        change.crossfade = length(
            "Crossfade with the Clip before",
            "Clip crossfade",
            sound.crossfade,
        );
        if change != ClipSoundChange::default() {
            let clip = clip.id;
            out.timeline
                .push(timeline::Edit::ClipSound { clip, change });
        }
    }

    /// How the selected Track sounds, if it is an audio one.
    pub(super) fn track(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        track: &Track,
        out: &mut Outcome,
    ) {
        let name = timeline::track_name(project, track.id);
        ui.label(RichText::new(name).strong());
        let TrackKind::Audio(sound) = track.kind else {
            return;
        };
        ui.label(match sound.layout {
            SoundLayout::Stereo => "Stereo",
            SoundLayout::Mono => "Mono: heard on both sides alike",
        });
        let id = ui.make_persistent_id(("track sound", track.id));
        let shown = decibels::gain(sound.gain);
        let names = ("Gain", "Track gain");
        let gain = self.typed(ui, id, names, &shown, out, decibels::parse_gain);
        let shown = decibels::pan(sound.pan);
        let names = ("Pan", "Track pan");
        let pan = self.typed(ui, id, names, &shown, out, decibels::parse_pan);
        let mut muted = sound.muted;
        let muted = (ui.checkbox(&mut muted, "Muted").changed()).then_some(muted);
        if gain.is_some() || pan.is_some() || muted.is_some() {
            out.timeline.push(timeline::Edit::TrackSound {
                track: track.id,
                gain,
                pan,
                muted,
            });
        }
    }

    /// A box under `name`, for screen readers `label`, that holds `shown`.
    /// Returns what `parse` makes of what was typed, once the box lets go.
    fn typed<T>(
        &mut self,
        ui: &mut Ui,
        id: Id,
        (name, label): (&str, &str),
        shown: &str,
        out: &mut Outcome,
        parse: impl FnOnce(&str) -> Result<T, String>,
    ) -> Option<T> {
        ui.label(name);
        let typed = (self.drafts).text_box(ui, id.with(label), label, shown, Entry::Value)?;
        match parse(&typed) {
            Ok(value) => Some(value),
            Err(why) => {
                out.refused = Some(format!("{name}: {why}"));
                None
            }
        }
    }

    /// A box holding one of the Clip's times as timecode. Returns the time
    /// typed, once the box lets go, if it names another one.
    fn time(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        clip: ClipId,
        name: &str,
        current: Rational,
        out: &mut Outcome,
    ) -> Option<Rational> {
        ui.label(name);
        let id = ui.make_persistent_id(("clip", clip, name));
        let shown = timecode::format(current, project.edit_rate);
        let label = format!("Clip {}", name.to_lowercase());
        let typed = self.drafts.text_box(ui, id, &label, &shown, Entry::Value)?;
        let parsed = timecode::parse(&typed, project.edit_rate);
        if parsed.is_none() {
            out.refused = Some(format!(
                "{name}: “{}” is not a timecode: write it like 00:00:02:12.",
                typed.trim()
            ));
        }
        parsed
    }
}

/// What the user wrote for the length of a fade, as a timecode or in seconds.
fn parse_length(written: &str, rate: EditRate) -> Result<Rational, String> {
    let seconds = written.trim().trim_end_matches(['s', 'S']).trim_end();
    timecode::parse(written, rate)
        .or_else(|| super::rational(seconds))
        .filter(|&length| length >= Rational::ZERO)
        .ok_or_else(|| {
            let written = written.trim();
            format!("“{written}” is not a length: write it like 00:00:01:12, or 1.5 s.")
        })
}

/// The menu that pins a Clip to one of its Shot's Takes, or lets it follow
/// the selected one.
fn take_menu(ui: &mut Ui, shot: &Shot, clip: ClipId, pinned: Option<TakeId>, out: &mut Outcome) {
    const FOLLOWS: &str = "Follows the selected Take";
    ui.label("Take");
    let shown = pinned.map_or(FOLLOWS.to_owned(), |take| format!("Pinned to Take {take}"));
    let menu = egui::ComboBox::from_id_salt(("clip take", clip))
        .selected_text(shown)
        .show_ui(ui, |ui| {
            let takes = shot.takes.iter().rev().map(|take| Some(take.id));
            for take in std::iter::once(None).chain(takes) {
                let text = take.map_or(FOLLOWS.to_owned(), |take| format!("Pin to Take {take}"));
                let item = ui.selectable_label(take == pinned, &text);
                item.widget_info(|| WidgetInfo::labeled(Role::Button, true, text.clone()));
                if item.clicked() && take != pinned {
                    out.timeline.push(timeline::Edit::Pin { clip, take });
                }
            }
        });
    menu.response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Clip Take"));
}
