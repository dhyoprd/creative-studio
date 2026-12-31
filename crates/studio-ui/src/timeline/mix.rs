//! The mix on the Clips of audio Tracks: the line of a Clip's gain, with its
//! fades and crossfades at the ends of it, and the handles that change them. A
//! drag asks for its change once, when it ends, and so does a held arrow key.

use egui::{
    CursorIcon, EventFilter, Id, Key, Modifiers, PointerButton, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use studio_core::{
    Clip, ClipId, ClipSoundChange, FadeShape, FadesInEffect, Gain, Project, Rational, SoundFormat,
    Track,
};

use super::draw::HANDLE;
use super::{Edit, Outcome, picked};
use crate::ruler::Scale;
use crate::snap::{Grid, frame_length, seconds};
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
/// The least that a fade's handle has to move for a drag to count, in points.
const LEAST_MOVE: f64 = 0.5;
/// The least width of a Clip that has handles.
const LEAST_WIDTH: f32 = 40.0;
/// How many lines a crossfade's curve is drawn with.
const CURVE: u32 = 12;

/// What of the mix a handle changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Gain,
    Edge(Edge),
}

/// A fade, whose handle is where it is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Edge {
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
            Part::Edge(Edge::FadeIn) => format!("Fade in of Clip {clip}"),
            Part::Edge(Edge::FadeOut) => format!("Fade out of Clip {clip}"),
            Part::Edge(Edge::Crossfade) => format!("Crossfade into Clip {clip}"),
        }
    }

    /// The arrow keys that make it less and more.
    fn keys(self) -> [Key; 2] {
        match self {
            Part::Gain => [Key::ArrowDown, Key::ArrowUp],
            Part::Edge(_) => [Key::ArrowLeft, Key::ArrowRight],
        }
    }
}

/// A drag under way.
#[derive(Debug, Clone, Copy)]
struct Hold {
    clip: ClipId,
    part: Part,
    /// Where it was taken hold of: the time, which stays when the panel scrolls,
    /// and the height.
    time: f64,
    y: f32,
}

/// What the arrow keys came to so far, while one is down.
#[derive(Debug, Clone, Copy)]
struct Steps {
    clip: ClipId,
    /// The handle that has the keyboard.
    handle: Id,
    keys: [Key; 2],
    change: ClipSoundChange,
}

/// A Clip on an audio Track, and what counts of its fades.
#[derive(Clone, Copy)]
pub(super) struct FadedClip<'a> {
    project: &'a Project,
    track: &'a Track,
    index: usize,
    clip: &'a Clip,
    fades: FadesInEffect,
}

impl<'a> FadedClip<'a> {
    /// The `index`th of `track`, which may be one that isn't in `project` yet.
    pub(super) fn of(
        project: &'a Project,
        track: &'a Track,
        index: usize,
    ) -> Option<FadedClip<'a>> {
        Some(FadedClip {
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
    fn before(&self) -> Option<FadedClip<'a>> {
        let before = FadedClip::of(self.project, self.track, self.index.checked_sub(1)?)?;
        (before.clip.end() == Some(self.clip.start)).then_some(before)
    }

    /// How long the Clip is, in samples.
    fn length(&self) -> u64 {
        let end = self.clip.end().map_or(0, samples);
        end.saturating_sub(samples(self.clip.start))
    }

    /// Where on the Timeline the handle of a fade is.
    fn at(&self, edge: Edge) -> Option<Rational> {
        let clip = self.clip;
        match edge {
            Edge::FadeIn => clip.start.checked_add(time_of(self.fades.fade_in)?),
            Edge::FadeOut => self.end()?.checked_sub(time_of(self.fades.fade_out)?),
            Edge::Crossfade => clip.start.checked_add(time_of(self.fades.reach_before)?),
        }
    }

    /// The parts that have a handle, the topmost last: where there is a
    /// crossfade there is no other fade, and a crossfade needs a Clip that
    /// touches.
    fn parts(&self) -> impl Iterator<Item = Part> {
        let fade_in = (Edge::FadeIn, self.fades.reach_before == 0);
        let fade_out = (Edge::FadeOut, self.fades.reach_after == 0);
        // Where the two meet, the one with the more way to go is on top.
        let [below, above] = match self.fades.fade_in > self.length() / 2 {
            true => [fade_out, fade_in],
            false => [fade_in, fade_out],
        };
        let crossfade = (Edge::Crossfade, self.before().is_some());
        let edges = [below, above, crossfade].into_iter();
        let edges = edges.filter_map(|(edge, has_handle)| has_handle.then_some(edge));
        std::iter::once(Part::Gain).chain(edges.map(Part::Edge))
    }

    /// The change that puts the handle of a fade at `to`, as near as there is
    /// room for.
    fn moved(&self, edge: Edge, to: Rational) -> Option<ClipSoundChange> {
        let FadesInEffect {
            reach_before,
            reach_after,
            fade_in,
            fade_out,
        } = self.fades;
        let left = |taken: [u64; 2]| time_of(self.length().saturating_sub(taken.iter().sum()));
        let within = |length: Rational, room: Rational| length.clamp(Rational::ZERO, room);
        // A fade that was shortened since it was set stays as it is seen.
        let as_seen = |set: Rational, counts: u64| match samples(set) == counts {
            true => None,
            false => time_of(counts),
        };
        let mut change = ClipSoundChange::default();
        match edge {
            Edge::FadeIn => {
                let length = to.checked_sub(self.clip.start)?;
                change.fade_in = Some(within(length, left([fade_out, reach_after])?));
                change.fade_out = as_seen(self.clip.sound.fade_out, fade_out);
            }
            Edge::FadeOut => {
                let length = self.end()?.checked_sub(to)?;
                change.fade_out = Some(within(length, left([fade_in, reach_before])?));
                change.fade_in = as_seen(self.clip.sound.fade_in, fade_in);
            }
            Edge::Crossfade => {
                let before = self.before()?;
                let taken = before.fades.reach_before + before.fades.fade_in;
                let in_before = time_of(before.length().saturating_sub(taken))?;
                let room = left([fade_out, reach_after])?.min(in_before);
                let reach = within(to.checked_sub(self.clip.start)?, room);
                change.crossfade = Some(reach.checked_add(reach)?);
                change.fade_out = as_seen(self.clip.sound.fade_out, fade_out);
            }
        }
        Some(change)
    }

    /// What the part is, in words.
    fn words(&self, part: Part) -> String {
        let sound = &self.clip.sound;
        let length = |length| timecode::length(length, self.project.edit_rate);
        match part {
            Part::Gain => decibels::gain(sound.gain),
            Part::Edge(Edge::FadeIn) => format!("Fade in {}", length(sound.fade_in)),
            Part::Edge(Edge::FadeOut) => format!("Fade out {}", length(sound.fade_out)),
            Part::Edge(Edge::Crossfade) => format!("Crossfade {}", length(sound.crossfade)),
        }
    }

    /// The value of the part as a number, for a screen reader.
    fn value(&self, part: Part) -> f64 {
        let length = |samples| time_of(samples).map_or(0.0, seconds);
        match part {
            Part::Gain => self.clip.sound.gain.decibels(),
            Part::Edge(Edge::FadeIn) => length(self.fades.fade_in),
            Part::Edge(Edge::FadeOut) => length(self.fades.fade_out),
            Part::Edge(Edge::Crossfade) => length(2 * self.fades.reach_before),
        }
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
    /// What letting go at `pointer` would change, where `faded` is the Clip that
    /// is held.
    fn change(&self, faded: &FadedClip<'_>, pointer: Pos2, on: Landing) -> Option<ClipSoundChange> {
        match self.part {
            Part::Gain => {
                let by = f64::from(self.y - pointer.y) * DECIBELS_PER_POINT;
                if by == 0.0 {
                    return None;
                }
                // A tenth of a decibel is as fine as anyone hears.
                let gain = faded.clip.sound.gain.decibels() + (by * 10.0).round() / 10.0;
                let is_near_none = on.snaps && gain.abs() < NEAR_NONE;
                Some(to_gain(if is_near_none { 0.0 } else { gain }))
            }
            Part::Edge(edge) => {
                let by = on.scale.at(pointer.x) - self.time;
                if by.abs() * f64::from(on.scale.pixels_per_second) < LEAST_MOVE {
                    return None;
                }
                let grid = match on.snaps {
                    true => Grid::Frames(faded.project.edit_rate),
                    false => Grid::Samples,
                };
                faded.moved(edge, grid.nearest(seconds(faded.at(edge)?) + by)?)
            }
        }
    }
}

/// The mix handles of the Timeline's Clips, and what is being done to one.
#[derive(Debug, Default)]
pub(super) struct MixHandles {
    held: Option<Hold>,
    steps: Option<Steps>,
}

impl MixHandles {
    /// Follows what is being done to a handle on `track`. Returns the Track as
    /// it would be if that ended now, and the change once it did end.
    pub(super) fn follow(
        &mut self,
        ui: &Ui,
        project: &Project,
        track: &Track,
        on: Landing,
    ) -> (Option<Track>, Option<Edit>) {
        let done = self.dragged(ui, project, track, on);
        let Some((clip, change, has_ended)) = done.or_else(|| self.stepping(ui, track)) else {
            return (None, None);
        };
        let planned = track.with_clip_sound(clip, change);
        let is_new = has_ended && planned != *track;
        let edit = is_new.then_some(Edit::ClipSound { clip, change });
        (Some(planned), edit)
    }

    /// The Clip on `track` whose handle is dragged, what that comes to, and
    /// whether it was let go of just now.
    fn dragged(
        &mut self,
        ui: &Ui,
        project: &Project,
        track: &Track,
        on: Landing,
    ) -> Option<(ClipId, ClipSoundChange, bool)> {
        let held = self.held?;
        let index = track.clips.iter().position(|clip| clip.id == held.clip)?;
        let (escaped, down, released, pointer) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Escape),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.latest_pos(),
            )
        });
        if escaped || !down {
            self.held = None;
        }
        if escaped || !(down || released) {
            return None;
        }
        let faded = FadedClip::of(project, track, index)?;
        let change = held.change(&faded, pointer?, on)?;
        Some((held.clip, change, released))
    }

    /// The same for the one that the arrow keys change, until they are let go of
    /// or lead elsewhere.
    fn stepping(&mut self, ui: &Ui, track: &Track) -> Option<(ClipId, ClipSoundChange, bool)> {
        let steps = self.steps?;
        track.clips.iter().find(|clip| clip.id == steps.clip)?;
        let has_ended = !ui.memory(|memory| memory.has_focus(steps.handle))
            || !ui.input(|i| steps.keys.iter().any(|&key| i.key_down(key)));
        if has_ended {
            self.steps = None;
        }
        Some((steps.clip, steps.change, has_ended))
    }

    /// Draws the mix of a Clip in `room`, and lets its handles be used. The
    /// keyboard is led only to those of the Clip that `is_selected`, so that it
    /// needn't go through those of all.
    #[expect(clippy::too_many_arguments, reason = "one call, which names them all")]
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        faded: FadedClip<'_>,
        room: Rect,
        on: Landing,
        is_selected: bool,
        out: &mut Outcome,
    ) {
        line(ui, &faded, room, on.scale);
        let clip = faded.clip.id;
        let holds = |held: Option<Hold>| held.is_some_and(|held| held.clip == clip);
        if room.width() < LEAST_WIDTH && !holds(self.held) {
            return;
        }
        let mut sense = Sense::CLICK | Sense::DRAG;
        sense.set(Sense::FOCUSABLE, is_selected);
        for part in faded.parts() {
            let Some(grip) = grip(&faded, part, room, on.scale) else {
                continue;
            };
            let response = ui.interact(grip, id.with(part), sense);
            let (value, name) = (faded.value(part), part.name(clip));
            response.widget_info(|| WidgetInfo::slider(true, value, &name));
            picked(&response, faded.project, faded.clip, out);
            if response.drag_started_by(PointerButton::Primary)
                && let Some(from) = ui.input(|i| i.pointer.press_origin())
            {
                self.held = Some(Hold {
                    clip,
                    part,
                    time: on.scale.at(from.x),
                    y: from.y,
                });
            }
            let is_held = holds(self.held.filter(|held| held.part == part));
            handle(ui, &response, part, grip, is_held);
            if is_held {
                response.show_tooltip_text(faded.words(part));
            }
            self.step(ui, &response, &faded, part);
        }
    }

    /// Takes in what the arrow keys make of a part, while its handle has the
    /// keyboard.
    fn step(&mut self, ui: &Ui, response: &Response, faded: &FadedClip<'_>, part: Part) {
        let Some(change) = stepped(ui, response, faded, part) else {
            return;
        };
        let handle = response.id;
        let so_far = self.steps.filter(|steps| steps.handle == handle);
        let so_far = so_far.map(|steps| steps.change).unwrap_or_default();
        self.steps = Some(Steps {
            clip: faded.clip.id,
            handle,
            keys: part.keys(),
            change: ClipSoundChange {
                gain: change.gain.or(so_far.gain),
                fade_in: change.fade_in.or(so_far.fade_in),
                fade_out: change.fade_out.or(so_far.fade_out),
                crossfade: change.crossfade.or(so_far.crossfade),
            },
        });
        ui.ctx().request_repaint();
    }
}

/// What the arrow keys that were pressed just now make of a part.
fn stepped(
    ui: &Ui,
    response: &Response,
    faded: &FadedClip<'_>,
    part: Part,
) -> Option<ClipSoundChange> {
    if !response.has_focus() {
        return None;
    }
    let arrows = EventFilter {
        vertical_arrows: part == Part::Gain,
        horizontal_arrows: part != Part::Gain,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
    let [less, more] = ui.input_mut(|i| {
        part.keys()
            .map(|key| i.count_and_consume_key(Modifiers::NONE, key) as f64)
    });
    let by = more - less;
    if by == 0.0 {
        return None;
    }
    match part {
        Part::Gain => Some(to_gain(faded.clip.sound.gain.decibels() + by * STEP)),
        Part::Edge(edge) => {
            let rate = faded.project.edit_rate;
            let to = seconds(faded.at(edge)?) + by * frame_length(rate);
            faded.moved(edge, Grid::Frames(rate).nearest(to)?)
        }
    }
}

fn to_gain(decibels: f64) -> ClipSoundChange {
    ClipSoundChange {
        gain: Some(decibels::nearest(decibels)),
        ..ClipSoundChange::default()
    }
}

/// Where the handle of `part` is.
fn grip(faded: &FadedClip<'_>, part: Part, room: Rect, scale: Scale) -> Option<Rect> {
    let edge = match part {
        Part::Gain => {
            let y = height(faded.clip.sound.gain, room);
            let line = Rect::from_x_y_ranges(room.x_range(), y - LINE_REACH..=y + LINE_REACH);
            // The edges are for trimming.
            return Some(line.shrink2(vec2(HANDLE, 0.0)));
        }
        Part::Edge(edge) => edge,
    };
    let x = scale.x(faded.at(edge)?);
    let half = GRIP / 2.0;
    let centre = match edge {
        // It sits on the cut, over the edges of both Clips.
        Edge::Crossfade => pos2(x, room.bottom() - half),
        Edge::FadeIn | Edge::FadeOut => {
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
            Part::Edge(_) => CursorIcon::ResizeHorizontal,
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
        Part::Edge(Edge::FadeIn | Edge::FadeOut) => {
            painter.rect(
                square,
                1.0,
                visuals.extreme_bg_color,
                stroke,
                StrokeKind::Inside,
            );
        }
        Part::Edge(Edge::Crossfade) => {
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
fn line(ui: &Ui, faded: &FadedClip<'_>, room: Rect, scale: Scale) -> Option<()> {
    let FadesInEffect {
        reach_before,
        reach_after,
        ..
    } = faded.fades;
    let clip = faded.clip;
    let top = height(clip.sound.gain, room);
    let at = |x: f32, level: f64| pos2(x, room.bottom() - (room.bottom() - top) * level as f32);
    let (start, end) = (scale.x(clip.start), scale.x(faded.end()?));
    let wide = |samples: u64| {
        Some((seconds(time_of(samples)?) * f64::from(scale.pixels_per_second)) as f32)
    };
    // From silence to all of it, over so much of the width.
    let rise = |from: f32, to: f32, shape: FadeShape| {
        let steps = if shape == FadeShape::Even { 1 } else { CURVE };
        (0..=steps).map(move |step| {
            let part = f64::from(step) / f64::from(steps);
            at(from + (to - from) * part as f32, shape.level(part))
        })
    };
    let rising = match wide(reach_before)? {
        0.0 => rise(start, start + wide(faded.fades.fade_in)?, FadeShape::Even),
        reach => rise(start - reach, start + reach, FadeShape::EvenPower),
    };
    let falling = match wide(reach_after)? {
        0.0 => rise(end, end - wide(faded.fades.fade_out)?, FadeShape::Even),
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
    let (lowest, highest) = (Gain::LOWEST.decibels(), Gain::HIGHEST.decibels());
    let part = (gain.decibels() - lowest) / (highest - lowest);
    room.bottom() - room.height() * part as f32
}

fn samples(time: Rational) -> u64 {
    SoundFormat::PROJECT.first_sample(time)
}

fn time_of(samples: u64) -> Option<Rational> {
    SoundFormat::PROJECT.time_of(samples)
}
