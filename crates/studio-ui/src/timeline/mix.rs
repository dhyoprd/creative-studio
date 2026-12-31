//! The mix on the Clips of audio Tracks: the line of a Clip's gain, with its
//! fades and crossfades at the ends of it, and the handles that change them. A
//! drag asks for its change once, when it ends.

use egui::{
    CursorIcon, EventFilter, Id, Key, Modifiers, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use studio_core::{
    Clip, ClipId, ClipSoundChange, FadeShape, FadesInEffect, Gain, Project, Rational, SoundFormat,
    Track,
};

use super::Edit;
use super::draw::HANDLE;
use super::snap::{Grid, seconds};
use crate::ruler::Scale;
use crate::{decibels, timecode};

/// How many decibels a point of a drag is. Finer than the line is drawn, so
/// that a gain can be set by hand.
const DECIBELS_PER_POINT: f64 = 0.2;
/// How near 0 dB a dragged gain lands on it, in decibels.
const NEAR_NONE: f64 = 0.5;
/// How many decibels an arrow key changes a gain by.
const STEP: f64 = 0.5;
/// How wide and high a handle is, and how far from the gain line it is held.
const GRIP: f32 = 9.0;
const LINE_REACH: f32 = 3.0;
/// The least width of a Clip that has handles.
const LEAST_WIDTH: f32 = 40.0;
/// How many lines a crossfade's curve is drawn with.
const CURVE: u32 = 12;

/// What of the mix is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Gain,
    FadeIn,
    FadeOut,
    /// The crossfade with the Clip before.
    Crossfade,
}

impl Part {
    /// What the handle for it of `clip` is called.
    fn name(self, clip: ClipId) -> String {
        match self {
            Part::Gain => format!("Gain of Clip {clip}"),
            Part::FadeIn => format!("Fade in of Clip {clip}"),
            Part::FadeOut => format!("Fade out of Clip {clip}"),
            Part::Crossfade => format!("Crossfade into Clip {clip}"),
        }
    }
}

/// A drag under way.
#[derive(Debug, Clone, Copy)]
pub(super) struct Hold {
    clip: ClipId,
    part: Part,
    /// Where it was taken hold of.
    from: Pos2,
}

/// A Clip on an audio Track, and what counts of its fades.
#[derive(Clone, Copy)]
pub(super) struct Mixed<'a> {
    project: &'a Project,
    track: &'a Track,
    index: usize,
    clip: &'a Clip,
    fades: FadesInEffect,
}

impl<'a> Mixed<'a> {
    pub(super) fn of(project: &'a Project, track: &'a Track, index: usize) -> Option<Mixed<'a>> {
        Some(Mixed {
            project,
            track,
            index,
            clip: track.clips.get(index)?,
            fades: project.fades_in_effect(track, index)?,
        })
    }

    /// When the Clip is over: at its end, or sooner where its media runs out.
    fn end(&self) -> Option<Rational> {
        self.project.media_end(self.track.kind, self.clip)
    }

    /// The Clip that ends where this one starts, if one does.
    fn before(&self) -> Option<Mixed<'a>> {
        let before = Mixed::of(self.project, self.track, self.index.checked_sub(1)?)?;
        (before.clip.end() == Some(self.clip.start)).then_some(before)
    }

    /// How long the Clip is, in samples.
    fn length(&self) -> u64 {
        let end = self.clip.end().map_or(0, samples);
        end.saturating_sub(samples(self.clip.start))
    }

    /// Where on the Timeline the handle of a fade is.
    fn edge(&self, part: Part) -> Option<Rational> {
        let clip = self.clip;
        match part {
            Part::Gain => None,
            Part::FadeIn => clip.start.checked_add(time(self.fades.fade_in)?),
            Part::FadeOut => self.end()?.checked_sub(time(self.fades.fade_out)?),
            Part::Crossfade => clip.start.checked_add(time(self.fades.reach_before)?),
        }
    }

    /// The parts that have a handle: where there is a crossfade there is no
    /// other fade, and a crossfade needs a Clip that touches.
    fn parts(&self) -> impl Iterator<Item = Part> {
        [
            (Part::Gain, true),
            (Part::FadeIn, self.fades.reach_before == 0),
            (Part::FadeOut, self.fades.reach_after == 0),
            (Part::Crossfade, self.before().is_some()),
        ]
        .into_iter()
        .filter_map(|(part, is_there)| is_there.then_some(part))
    }

    /// The change that puts the handle of a fade at `edge`, as near as there is
    /// room for.
    fn with_edge(&self, part: Part, edge: Rational) -> Option<ClipSoundChange> {
        let FadesInEffect {
            reach_before,
            reach_after,
            fade_in,
            fade_out,
        } = self.fades;
        let left = |taken: [u64; 2]| time(self.length().saturating_sub(taken.iter().sum()));
        let within = |length: Rational, room: Rational| length.clamp(Rational::ZERO, room);
        let mut change = ClipSoundChange::default();
        match part {
            Part::Gain => return None,
            Part::FadeIn => {
                let length = edge.checked_sub(self.clip.start)?;
                change.fade_in = Some(within(length, left([fade_out, reach_after])?));
            }
            Part::FadeOut => {
                let length = self.end()?.checked_sub(edge)?;
                change.fade_out = Some(within(length, left([fade_in, reach_before])?));
            }
            Part::Crossfade => {
                let before = self.before()?;
                let there = before.fades.reach_before + before.fades.fade_in;
                let there = time(before.length().saturating_sub(there))?;
                let room = left([fade_out, reach_after])?.min(there);
                let reach = within(edge.checked_sub(self.clip.start)?, room);
                change.crossfade = Some(reach.checked_add(reach)?);
                // The two can't be at once.
                let fades_in = reach > Rational::ZERO && self.clip.sound.fade_in > Rational::ZERO;
                change.fade_in = fades_in.then_some(Rational::ZERO);
            }
        }
        Some(change)
    }

    /// What `change` makes of the part, in words.
    fn said(&self, part: Part, change: &ClipSoundChange) -> String {
        let of = |length: Option<Rational>| {
            timecode::length(length.unwrap_or_default(), self.project.edit_rate)
        };
        match part {
            Part::Gain => decibels::gain(change.gain.unwrap_or(self.clip.sound.gain)),
            Part::FadeIn => format!("Fade in {}", of(change.fade_in)),
            Part::FadeOut => format!("Fade out {}", of(change.fade_out)),
            Part::Crossfade => format!("Crossfade {}", of(change.crossfade)),
        }
    }

    /// The value of the part as a number, for a screen reader.
    fn value(&self, part: Part) -> f64 {
        let length = |samples| time(samples).map_or(0.0, seconds);
        match part {
            Part::Gain => of(self.clip.sound.gain),
            Part::FadeIn => length(self.fades.fade_in),
            Part::FadeOut => length(self.fades.fade_out),
            Part::Crossfade => length(2 * self.fades.reach_before),
        }
    }

    /// Whether `change` changes anything.
    fn is_new(&self, change: &ClipSoundChange) -> bool {
        let sound = &self.clip.sound;
        change.gain.is_some_and(|gain| gain != sound.gain)
            || change.fade_in.is_some_and(|fade| fade != sound.fade_in)
            || change.fade_out.is_some_and(|fade| fade != sound.fade_out)
            || change.crossfade.is_some_and(|fade| fade != sound.crossfade)
    }

    fn edit(&self, change: ClipSoundChange) -> Option<Edit> {
        self.is_new(&change).then_some(Edit::ClipSound {
            clip: self.clip.id,
            change,
        })
    }
}

/// How a drag lands.
#[derive(Clone, Copy)]
pub(super) struct Landing {
    pub(super) scale: Scale,
    /// Whether it snaps, to frames and to 0 dB.
    pub(super) snaps: bool,
}

impl Hold {
    /// What letting go at `pointer` would change, where `mixed` is the Clip
    /// that is held.
    fn change(&self, mixed: &Mixed<'_>, pointer: Pos2, on: Landing) -> Option<ClipSoundChange> {
        let by = pointer - self.from;
        if self.part == Part::Gain {
            let gain = of(mixed.clip.sound.gain) - f64::from(by.y) * DECIBELS_PER_POINT;
            let gain = match on.snaps && gain.abs() < NEAR_NONE {
                true => 0.0,
                // A tenth of a decibel is as fine as anyone hears.
                false => (gain * 10.0).round() / 10.0,
            };
            return Some(ClipSoundChange {
                gain: Some(decibels::nearest(gain)),
                ..ClipSoundChange::default()
            });
        }
        let grid = match on.snaps {
            true => Grid::Frames(mixed.project.edit_rate),
            false => Grid::Samples,
        };
        let edge = mixed.edge(self.part)?;
        if by.x == 0.0 {
            return Some(ClipSoundChange::default());
        }
        let edge = seconds(edge) + f64::from(by.x / on.scale.pixels_per_second);
        mixed.with_edge(self.part, grid.nearest(edge)?)
    }
}

/// The mix handles of the Timeline's Clips, and the drag of one of them.
#[derive(Debug, Default)]
pub(super) struct Mix {
    held: Option<Hold>,
}

impl Mix {
    /// Whether a handle of `clip` is held.
    pub(super) fn holds(&self, clip: ClipId) -> bool {
        self.held.is_some_and(|held| held.clip == clip)
    }

    /// Draws the mix of a Clip on an audio Track in `room`, and lets its handles
    /// be used. `is_selected` ones take the keyboard too, so that it isn't led
    /// past those of every Clip. Returns the change that was made.
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        mixed: Mixed<'_>,
        room: Rect,
        on: Landing,
        is_selected: bool,
    ) -> Option<Edit> {
        let mut edit = None;
        let held = self.held.filter(|held| held.clip == mixed.clip.id);
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let planned = held
            .zip(pointer)
            .and_then(|(held, pointer)| held.change(&mixed, pointer, on));
        if held.is_some() {
            let (escaped, down, released) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::Escape),
                    i.pointer.primary_down(),
                    i.pointer.primary_released(),
                )
            });
            if escaped || !down {
                self.held = None;
            }
            if released && !escaped {
                edit = planned.and_then(|change| mixed.edit(change));
            }
        }
        // As it would be, while a handle of it is held.
        let shown = self.held.and(planned).map(|change| {
            let mut track = mixed.track.clone();
            if let Some(clip) = track.clips.get_mut(mixed.index) {
                clip.sound = change.of(clip.sound);
            }
            track
        });
        let shown = shown.as_ref().unwrap_or(mixed.track);
        let Some(shown) = Mixed::of(mixed.project, shown, mixed.index) else {
            return edit;
        };
        line(ui, &shown, room, on.scale);
        if room.width() < LEAST_WIDTH && self.held.is_none() {
            return edit;
        }
        for part in mixed.parts() {
            let Some(grip) = grip(&shown, part, room, on.scale) else {
                continue;
            };
            let sense = match is_selected {
                true => Sense::click_and_drag(),
                false => Sense::DRAG,
            };
            let response = ui.interact(grip, id.with(part), sense);
            let (value, name) = (shown.value(part), part.name(mixed.clip.id));
            response.widget_info(|| WidgetInfo::slider(true, value, &name));
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(from) = ui.input(|i| i.pointer.press_origin())
            {
                self.held = Some(Hold {
                    clip: mixed.clip.id,
                    part,
                    from,
                });
            }
            let is_held = self
                .held
                .is_some_and(|held| held.part == part && held.clip == mixed.clip.id);
            handle(ui, &response, part, grip, is_held);
            if is_held && let Some(change) = &planned {
                response.show_tooltip_text(mixed.said(part, change));
            }
            edit = edit.or_else(|| mixed.edit(stepped(ui, &response, &mixed, part)?));
        }
        edit
    }
}

/// What the arrow keys make of a part, while its handle has the keyboard.
fn stepped(ui: &Ui, response: &Response, mixed: &Mixed<'_>, part: Part) -> Option<ClipSoundChange> {
    if !response.has_focus() {
        return None;
    }
    let is_gain = part == Part::Gain;
    let arrows = EventFilter {
        vertical_arrows: is_gain,
        horizontal_arrows: !is_gain,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
    let keys = match is_gain {
        true => [Key::ArrowDown, Key::ArrowUp],
        false => [Key::ArrowLeft, Key::ArrowRight],
    };
    let by = ui.input_mut(|i| {
        let [less, more] = keys.map(|key| i.count_and_consume_key(Modifiers::NONE, key) as f64);
        more - less
    });
    if by == 0.0 {
        return None;
    }
    if is_gain {
        return Some(ClipSoundChange {
            gain: Some(decibels::nearest(of(mixed.clip.sound.gain) + by * STEP)),
            ..ClipSoundChange::default()
        });
    }
    let rate = mixed.project.edit_rate;
    let frame = f64::from(rate.den()) / f64::from(rate.num());
    let edge = seconds(mixed.edge(part)?) + by * frame;
    mixed.with_edge(part, Grid::Frames(rate).nearest(edge)?)
}

/// Where the handle of `part` is.
fn grip(mixed: &Mixed<'_>, part: Part, room: Rect, scale: Scale) -> Option<Rect> {
    if part == Part::Gain {
        let y = height(mixed.clip.sound.gain, room);
        let line = Rect::from_x_y_ranges(room.x_range(), y - LINE_REACH..=y + LINE_REACH);
        // The edges are for trimming.
        return Some(line.shrink2(vec2(HANDLE, 0.0)));
    }
    let x = scale.x(mixed.edge(part)?);
    let half = GRIP / 2.0;
    let centre = match part {
        // It sits on the cut, over the edges of both Clips.
        Part::Crossfade => pos2(x, room.bottom() - half),
        _ => {
            let (from, to) = (room.left() + HANDLE + half, room.right() - HANDLE - half);
            pos2(x.max(from).min(to.max(from)), room.top() + half)
        }
    };
    Some(Rect::from_center_size(centre, vec2(GRIP, GRIP)))
}

/// A square for a fade, a diamond for a crossfade, and nothing but the line for
/// the gain.
fn handle(ui: &Ui, response: &Response, part: Part, grip: Rect, is_held: bool) {
    let is_near = response.hovered() || is_held;
    if is_near {
        ui.ctx().set_cursor_icon(match part {
            Part::Gain => CursorIcon::ResizeVertical,
            _ => CursorIcon::ResizeHorizontal,
        });
    }
    let visuals = ui.visuals();
    let stroke = match response.has_focus() || is_near {
        true => Stroke::new(2.0, visuals.selection.stroke.color),
        false => Stroke::new(1.0, visuals.strong_text_color()),
    };
    let square = grip.shrink(1.0);
    let painter = ui.painter();
    match part {
        Part::Gain if response.has_focus() => {
            painter.rect_stroke(grip, 1.0, stroke, StrokeKind::Outside);
        }
        Part::Gain => {}
        Part::FadeIn | Part::FadeOut => {
            painter.rect(
                square,
                1.0,
                visuals.extreme_bg_color,
                stroke,
                StrokeKind::Inside,
            );
        }
        Part::Crossfade => {
            let corners = vec![
                square.center_top(),
                square.right_center(),
                square.center_bottom(),
                square.left_center(),
            ];
            painter.add(Shape::convex_polygon(
                corners,
                visuals.extreme_bg_color,
                stroke,
            ));
        }
    }
}

/// The level of the Clip over its time: its gain, and down to the bottom where
/// it fades. A crossfade goes on into the Clip before and after.
fn line(ui: &Ui, mixed: &Mixed<'_>, room: Rect, scale: Scale) -> Option<()> {
    let FadesInEffect {
        reach_before,
        reach_after,
        ..
    } = mixed.fades;
    let clip = mixed.clip;
    let top = height(clip.sound.gain, room);
    let at = |x: f32, level: f64| pos2(x, room.bottom() - (room.bottom() - top) * level as f32);
    let (start, end) = (scale.x(clip.start), scale.x(mixed.end()?));
    let wide =
        |samples: u64| Some((seconds(time(samples)?) * f64::from(scale.pixels_per_second)) as f32);
    // From silence to all of it, over so much of the width.
    let rise = |from: f32, to: f32, shape: FadeShape| {
        let steps = if shape == FadeShape::Even { 1 } else { CURVE };
        (0..=steps).map(move |step| {
            let part = f64::from(step) / f64::from(steps);
            at(from + (to - from) * part as f32, shape.level(part))
        })
    };
    let rising = match wide(reach_before)? {
        0.0 => rise(start, start + wide(mixed.fades.fade_in)?, FadeShape::Even),
        reach => rise(start - reach, start + reach, FadeShape::EvenPower),
    };
    let falling = match wide(reach_after)? {
        0.0 => rise(end, end - wide(mixed.fades.fade_out)?, FadeShape::Even),
        reach => rise(end + reach, end - reach, FadeShape::EvenPower),
    };
    let stroke = Stroke::new(1.5, ui.visuals().strong_text_color());
    let line = rising.chain(falling.rev()).collect();
    ui.painter().add(Shape::line(line, stroke));
    Some(())
}

/// Where in `room` the line of `gain` is: the highest one at the top, and the
/// lowest at the bottom.
fn height(gain: Gain, room: Rect) -> f32 {
    let (lowest, highest) = (of(Gain::LOWEST), of(Gain::HIGHEST));
    let part = (of(gain) - lowest) / (highest - lowest);
    room.bottom() - room.height() * part as f32
}

/// `gain` in decibels.
fn of(gain: Gain) -> f64 {
    f64::from(i32::from(gain)) / 100.0
}

fn samples(time: Rational) -> u64 {
    SoundFormat::PROJECT.first_sample(time)
}

/// How long `samples` samples are.
fn time(samples: u64) -> Option<Rational> {
    Rational::new(
        i64::try_from(samples).ok()?,
        SoundFormat::PROJECT.sample_rate,
    )
    .ok()
}
