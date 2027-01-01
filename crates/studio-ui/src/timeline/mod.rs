//! The Timeline panel: the Tracks and their Clips on a ruler of timecode,
//! with a playhead, zoom and scroll. It draws a [`Project`] and hands back
//! what the user asked for as [`Edit`]s, one for each gesture, when the
//! gesture ends; it sends nothing itself. A refused edit therefore needs no
//! undoing here: the Clip is drawn where the project has it.

mod anchored;
mod dials;
mod draw;
mod gesture;
mod header;
mod menu;
mod meter;
mod mix;
mod seeded;
mod waveforms;

pub(crate) use draw::source_name;
pub(crate) use seeded::Seeded;

use egui::containers::scroll_area::{DragScroll, ScrollSource};
use egui::{CursorIcon, Id, Rect, Response, Sense, Ui, WidgetInfo, pos2, vec2};
use studio_core::api::Command;
use studio_core::{
    Clip, ClipId, ClipSoundChange, ClipSource, FitOfCue, Gain, Pan, Project, ProjectId, Rational,
    SoundLayout, TakeId, Track, TrackId, TrackKind, TrackSound,
};

use self::anchored::Anchored;
use self::dials::Dials;
use self::draw::{Beside, HANDLE, Highlight, REACH, lane_height};
use self::gesture::{Drag, Grip, Pointer};
use self::meter::Meter;
use self::mix::{FadedClip, Landing, MixHandles};
use self::waveforms::{Placed, Waveforms};
use crate::ruler::{self, RULER, Scale};
use crate::selection::Selection;
use crate::{Panel, assets, cues, fit, snap, storyboard, timecode};

/// A change the user made to the Timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Edit {
    Seed,
    AddTrack(TrackKind),
    /// Places all of a source on a Track, and that of a picture with its sound
    /// if it has any.
    Place {
        track: TrackId,
        source: ClipSource,
        start: Rational,
        out_point: Rational,
    },
    Move {
        clip: ClipId,
        track: Option<TrackId>,
        start: Rational,
    },
    Trim {
        clip: ClipId,
        in_point: Rational,
        out_point: Rational,
    },
    Remove(ClipId),
    /// Pins the Clip to a Take, or without one lets it follow again.
    Pin {
        clip: ClipId,
        take: Option<TakeId>,
    },
    /// Places the sound of a Clip's picture, linked with it.
    AddSound(ClipId),
    Link {
        picture: ClipId,
        sound: ClipId,
    },
    /// Unlinks the Clip and the one it is linked with.
    Unlink(ClipId),
    /// Changes how a Clip on an audio Track sounds, in what is given.
    ClipSound {
        clip: ClipId,
        change: ClipSoundChange,
    },
    /// Changes how an audio Track sounds, in what is given.
    TrackSound {
        track: TrackId,
        change: TrackSoundChange,
    },
}

/// What to change of how a Track sounds. What isn't given stays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TrackSoundChange {
    pub(crate) gain: Option<Gain>,
    pub(crate) pan: Option<Pan>,
    pub(crate) muted: Option<bool>,
}

impl Edit {
    /// The API command that makes this change to `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Edit::Seed => Command::SeedTimeline {
                project,
                track: None,
            },
            Edit::AddTrack(kind) => Command::AddTrack { project, kind },
            Edit::Place {
                track,
                source,
                start,
                out_point,
            } => Command::PlaceClip {
                project,
                track,
                source,
                start,
                in_point: Rational::ZERO,
                out_point,
                with_sound: true,
            },
            Edit::Move { clip, track, start } => Command::MoveClip {
                project,
                clip,
                track,
                start,
            },
            Edit::Trim {
                clip,
                in_point,
                out_point,
            } => Command::TrimClip {
                project,
                clip,
                in_point,
                out_point,
            },
            Edit::Remove(clip) => Command::RemoveClip { project, clip },
            Edit::Pin { clip, take } => Command::PinClip {
                project,
                clip,
                take,
            },
            Edit::AddSound(clip) => Command::AddClipSound { project, clip },
            Edit::Link { picture, sound } => Command::LinkClips {
                project,
                picture,
                sound,
            },
            Edit::Unlink(clip) => Command::UnlinkClip { project, clip },
            Edit::ClipSound { clip, change } => Command::SetClipSound {
                project,
                clip,
                change,
            },
            Edit::TrackSound { track, change } => Command::SetTrackSound {
                project,
                track,
                gain: change.gain,
                pan: change.pan,
                muted: change.muted,
            },
        }
    }
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) edits: Vec<Edit>,
    pub(crate) select: Option<Selection>,
    /// The playhead moved, so playback should scrub to it.
    pub(crate) scrub: Option<Rational>,
    /// The user clicked or dragged in the Timeline, so it has focus.
    pub(crate) focused: bool,
    /// The user asked for the Export dialog.
    pub(crate) export: bool,
    /// Why something the user typed was refused before it was ever sent.
    pub(crate) refused: Option<String>,
}

/// How far zoomed, in points per second, and how fast.
const ZOOM: f32 = 96.0;
const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 2.0..=2400.0;
const ZOOM_STEP: f32 = 1.5;
/// Room left after the last Clip to move or drop into, in seconds.
const SPARE_SECONDS: f32 = 10.0;

/// Held during a drag, it doesn't snap, whatever the switch says.
const FREE: egui::Modifiers = egui::Modifiers::ALT;

/// The panel's own state: how it is looked at and what is under way, never
/// project data.
#[derive(Debug)]
pub(crate) struct TimelinePanel {
    playhead: Rational,
    /// Where the playhead was when the pointer was pressed, while it is. The
    /// Timeline can play during a drag, which must not catch on a playhead
    /// running on under it.
    pressed_at: Option<Rational>,
    pixels_per_second: f32,
    /// How far it is scrolled, as last drawn.
    offset: f32,
    /// How wide the lanes' view is, as last drawn.
    width: f32,
    /// Where to scroll to on the next frame, after a zoom.
    scroll_to: Option<f32>,
    /// Whether what is dragged lands on frames, and on what is near.
    snaps: bool,
    drag: Option<Drag>,
    /// What the sounds on it look like.
    pub(crate) waveforms: Waveforms,
    mix: MixHandles,
    /// The gains and pans beside the lanes.
    dials: Dials,
    pub(crate) meter: Meter,
}

impl Default for TimelinePanel {
    fn default() -> TimelinePanel {
        TimelinePanel {
            playhead: Rational::ZERO,
            pressed_at: None,
            pixels_per_second: ZOOM,
            offset: 0.0,
            width: 0.0,
            scroll_to: None,
            snaps: true,
            drag: None,
            waveforms: Waveforms::default(),
            mix: MixHandles::default(),
            dials: Dials::default(),
            meter: Meter::default(),
        }
    }
}

/// What the lanes and their Clips are drawn from this frame.
#[derive(Clone, Copy)]
struct Drawn<'a> {
    project: &'a Project,
    fits: &'a [FitOfCue],
    selection: Selection,
    /// The Shots of the Cue whose Clip is selected, if one is.
    anchored: Option<Anchored<'a>>,
    scale: Scale,
}

/// One lane as drawn this frame.
#[derive(Debug, Clone, Copy)]
struct Lane {
    track: TrackId,
    area: Rect,
}

impl TimelinePanel {
    /// Where the playhead is, in seconds.
    pub(crate) fn playhead(&self) -> Rational {
        self.playhead
    }

    /// Moves the playhead to `time`, never before 0. It is not a scrub by
    /// the user, so no Outcome reports it.
    pub(crate) fn set_playhead(&mut self, time: Rational) {
        self.playhead = time.max(Rational::ZERO);
    }

    /// Draws the panel for `project`, whose Cues have these `fits` and in which
    /// `selection` is selected.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        fits: &[FitOfCue],
        selection: Selection,
    ) -> Outcome {
        let mut out = Outcome::default();
        let panel = ui.max_rect();
        self.waveforms.begin();
        // A drag ends on the frame its button is released.
        self.pressed_at = ui
            .input(|i| i.pointer.any_down() || i.pointer.any_released())
            .then(|| self.pressed_at.unwrap_or(self.playhead));
        self.toolbar(ui, project, selection, &mut out);
        ui.separator();
        if project.timeline.tracks.is_empty() {
            self.drag = None;
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                ui.heading(Panel::Timeline.empty_heading());
                ui.weak("Seed the Timeline from the Storyboard, or add a Track");
            });
            return out;
        }
        egui::ScrollArea::vertical()
            .id_salt("timeline tracks")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    header::show(ui, project, selection, &mut self.dials, &mut out);
                    self.lanes(ui, (project, fits), selection, panel, &mut out);
                });
            });
        out
    }

    fn toolbar(&mut self, ui: &mut Ui, project: &Project, selection: Selection, out: &mut Outcome) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Seed Timeline").clicked() {
                out.edits.push(Edit::Seed);
            }
            if ui.button("Add Track").clicked() {
                out.edits.push(Edit::AddTrack(TrackKind::Video));
            }
            ui.menu_button("Add audio Track", |ui| {
                for (name, layout) in [("Stereo", SoundLayout::Stereo), ("Mono", SoundLayout::Mono)]
                {
                    if ui.button(name).clicked() {
                        let kind = TrackKind::Audio(TrackSound::plain(layout));
                        out.edits.push(Edit::AddTrack(kind));
                    }
                }
            });
            if ui.button("Export…").clicked() {
                out.export = true;
            }
            ui.separator();
            if ui.button("Zoom out").clicked() {
                self.zoom(1.0 / ZOOM_STEP, self.playhead_in_view());
            }
            if ui.button("Zoom in").clicked() {
                self.zoom(ZOOM_STEP, self.playhead_in_view());
            }
            let free = ui.ctx().format_modifiers(FREE);
            ui.checkbox(&mut self.snaps, "Snap").on_hover_text(format!(
                "What you drag lands on frames, the playhead and the edges of Clips. \
                 Hold {free} to place it freely."
            ));
            ui.separator();
            if let Some(clip) = selection.clip_in(project) {
                menu::pin(ui, project, clip, out);
                menu::remove(ui, clip, out);
                // The same as a click with the other button opens, for those
                // who use the keyboard.
                ui.menu_button("Links", |ui| menu::links(ui, project, clip, out));
                ui.separator();
            }
            let at = timecode::format(self.playhead, project.edit_rate);
            let shown = ui.monospace(&at);
            shown.widget_info(|| {
                WidgetInfo::labeled(egui::Role::Label, true, format!("Playhead {at}"))
            });
            if project.timeline.tracks.iter().any(|t| t.kind.is_audio()) {
                ui.separator();
                self.meter.show(ui);
            }
        });
    }

    /// Zooms by `factor`, keeping what is `from_left` points into the lanes
    /// where it is.
    fn zoom(&mut self, factor: f32, from_left: f32) {
        let before = self.pixels_per_second;
        let after = (before * factor).clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
        let held = (self.offset + from_left) / before;
        self.scroll_to = Some((held * after - from_left).max(0.0));
        self.pixels_per_second = after;
    }

    /// How far into the view the playhead is, or 0 if it is out of it.
    fn playhead_in_view(&self) -> f32 {
        let at = snap::seconds(self.playhead) as f32 * self.pixels_per_second - self.offset;
        if (0.0..=self.width).contains(&at) {
            at
        } else {
            0.0
        }
    }

    /// The ruler and the lanes, scrolled together.
    fn lanes(
        &mut self,
        ui: &mut Ui,
        (project, fits): (&Project, &[FitOfCue]),
        selection: Selection,
        panel: Rect,
        out: &mut Outcome,
    ) {
        let tracks = &project.timeline.tracks;
        let last = tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter_map(Clip::end)
            .max()
            .unwrap_or(Rational::ZERO);
        let needed = (snap::seconds(last) as f32 + SPARE_SECONDS) * self.pixels_per_second;
        let mut scroll = egui::ScrollArea::horizontal()
            .id_salt("timeline lanes")
            .auto_shrink(false)
            // Dragging moves Clips, not the view.
            .scroll_source(ScrollSource {
                drag: DragScroll::Never,
                ..ScrollSource::ALL
            });
        if let Some(offset) = self.scroll_to.take() {
            scroll = scroll.horizontal_scroll_offset(offset);
        }
        let shown = scroll.show(ui, |ui| {
            let size = vec2(needed.max(ui.available_width()), height(project));
            let (area, _) = ui.allocate_exact_size(size, Sense::hover());
            let scale = Scale {
                left: area.left(),
                pixels_per_second: self.pixels_per_second,
            };
            let drawn = Drawn {
                project,
                fits,
                selection,
                anchored: Anchored::of(project, selection),
                scale,
            };
            self.ruler(ui, drawn, area, out);
            let lanes: Vec<_> = rows(project, area).collect();
            for &(_, lane) in &lanes {
                self.lane(ui, drawn, lane, out);
            }
            for &(track, lane) in &lanes {
                for clip in &track.clips {
                    self.clip(ui, drawn, track, clip, lane, out);
                }
                // Over all of its Clips, as a crossfade is on two of them.
                if track.kind.is_audio() {
                    self.mixes(ui, drawn, track, lane, out);
                }
            }
            if let Some(anchored) = drawn.anchored {
                anchored.show_end(ui, project, scale, area);
            }
            let lanes: Vec<_> = lanes.into_iter().map(|(_, lane)| lane).collect();
            self.dragging(ui, drawn, &lanes, panel, out);
            ruler::playhead(ui, scale.x(self.playhead), area.top(), area.bottom());
        });
        self.offset = shown.state.clamped_offset().x;
        self.width = shown.inner_rect.width();
        // Pinched, or scrolled with the zoom key held, over the lanes.
        if let Some(pointer) = ui.input(|i| i.pointer.hover_pos())
            && shown.inner_rect.contains(pointer)
        {
            let factor = ui.input(|i| i.zoom_delta());
            if factor != 1.0 {
                self.zoom(factor, pointer.x - shown.inner_rect.left());
                ui.ctx().request_repaint();
            }
        }
    }

    /// The ruler: a click or a drag on it puts the playhead there.
    fn ruler(&mut self, ui: &mut Ui, drawn: Drawn<'_>, area: Rect, out: &mut Outcome) {
        let Drawn { project, scale, .. } = drawn;
        let ruler = Rect::from_min_size(area.min, vec2(area.width(), RULER));
        let response = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Slider, true, "Timeline ruler"));
        self.seek(&response, drawn, out);
        ruler::ruler(ui, ruler, scale, project.edit_rate);
    }

    fn seek(&mut self, response: &Response, drawn: Drawn<'_>, out: &mut Outcome) {
        let Drawn { project, scale, .. } = drawn;
        if (response.clicked() || response.dragged())
            && let Some(pointer) = response.interact_pointer_pos()
            && let Some(time) = snap::frame(scale.at(pointer.x), project.edit_rate)
        {
            let time = time.max(Rational::ZERO);
            out.focused = true;
            if time != self.playhead {
                self.playhead = time;
                out.scrub = Some(time);
            }
        }
    }

    /// An empty lane: a click moves the playhead, and a Shot, a Cue or an Asset
    /// let go over it is placed there.
    fn lane(&mut self, ui: &mut Ui, drawn: Drawn<'_>, lane: Lane, out: &mut Outcome) {
        let Drawn { project, scale, .. } = drawn;
        let response = ui.interact(lane.area, lane_id(ui, lane.track), Sense::click());
        let name = format!("Lane of {}", track_name(project, lane.track));
        response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, name.clone()));
        self.seek(&response, drawn, out);
        ui.painter().rect_stroke(
            lane.area,
            0.0,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let seen = lane.area.intersect(ui.clip_rect());
        let dropped = storyboard::drop_target(ui, seen)
            .map(ClipSource::following)
            .or_else(|| cues::drop_target(ui, seen).map(ClipSource::following))
            .or_else(|| assets::drop_target(ui, seen).map(|asset| ClipSource::Asset { asset }));
        if let Some(ClipSource::Asset { asset }) = dropped
            && let Ok(asset) = project.asset(asset)
            && asset.kind().is_three_d()
        {
            out.refused = Some(format!(
                "“{}” can't go on the Timeline: a mesh or a splat is seen in a Set.",
                asset.name
            ));
        } else if let Some(source) = dropped
            && let Some(at) = ui.input(|i| i.pointer.latest_pos())
        {
            let pointer = self.pointer(ui, scale, at.x, Some(lane.track));
            out.edits
                .extend(gesture::place(project, lane.track, source, pointer));
        }
    }

    /// The mix of every Clip in sight on an audio Track.
    fn mixes(
        &mut self,
        ui: &mut Ui,
        drawn: Drawn<'_>,
        track: &Track,
        lane: Lane,
        out: &mut Outcome,
    ) {
        let Drawn {
            project,
            selection,
            scale,
            ..
        } = drawn;
        let on = Landing {
            scale,
            snaps: self.snaps_now(ui),
        };
        // As it would be, while a handle of it is held.
        let (shown, edit) = self.mix.follow(ui, project, track, on);
        out.edits.extend(edit);
        let shown = shown.as_ref().unwrap_or(track);
        for (index, clip) in track.clips.iter().enumerate() {
            let room = draw::under_words(draw::clip_box(scale, clip, lane.area));
            // A crossfade goes on into the Clip beside it.
            if !ui.is_rect_visible(room.expand2(vec2(room.width(), 0.0))) {
                continue;
            }
            if let Some(faded) = FadedClip::of(project, shown, index) {
                let id = lane_id(ui, lane.track).with(("mix", clip.id));
                let is_selected = selection == Selection::Clip(clip.id);
                self.mix.show(ui, id, faded, room, on, is_selected, out);
            }
        }
    }

    /// Whether what is dragged now snaps.
    fn snaps_now(&self, ui: &Ui) -> bool {
        self.snaps && !ui.input(|i| i.modifiers.contains(FREE))
    }

    fn pointer(&self, ui: &Ui, scale: Scale, x: f32, lane: Option<TrackId>) -> Pointer {
        Pointer {
            at: scale.at(x),
            lane,
            playhead: self.pressed_at.unwrap_or(self.playhead),
            reach: f64::from(REACH / scale.pixels_per_second),
            snaps: self.snaps_now(ui),
        }
    }

    /// One Clip: a click selects it, with the other button opens its menu, and
    /// dragging it or an edge of it starts a gesture.
    fn clip(
        &mut self,
        ui: &mut Ui,
        drawn: Drawn<'_>,
        track: &Track,
        clip: &Clip,
        lane: Lane,
        out: &mut Outcome,
    ) {
        let Drawn {
            project,
            fits,
            selection,
            scale,
            ..
        } = drawn;
        let rect = draw::clip_box(scale, clip, lane.area);
        // Narrow Clips keep a middle to be moved by.
        let handle = HANDLE.min(rect.width() / 3.0);
        let grip_at = |x: f32| {
            if x <= rect.left() + handle {
                Grip::Head
            } else if x >= rect.right() - handle {
                Grip::Tail
            } else {
                Grip::Body
            }
        };
        let id = lane_id(ui, lane.track).with(clip.id);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let beside = Beside {
            said: fit::of_clip(fits, clip, project.edit_rate),
            anchored_to: (selection.clip_in(project))
                .filter(|_| drawn.anchored.is_some_and(|shots| shots.has(clip)))
                .map(|selected| selected.id),
        };
        let caption = draw::caption(project, track, clip, beside);
        let label = draw::label(clip, &caption, project.edit_rate);
        let highlight = match selection {
            Selection::Clip(selected) if selected == clip.id => Highlight::Selected,
            Selection::Clip(selected) if clip.linked == Some(selected) => Highlight::Linked,
            _ => Highlight::None,
        };
        let selected = highlight == Highlight::Selected;
        response.widget_info(|| {
            WidgetInfo::selected(egui::Role::Button, true, selected, label.clone())
        });
        picked(&response, project, clip, out);
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
        {
            self.drag = Some(Drag {
                clip: clip.id,
                grip: grip_at(press.x),
                grabbed: scale.at(press.x),
            });
        }
        if let Some(pointer) = response.hover_pos() {
            ui.ctx().set_cursor_icon(match grip_at(pointer.x) {
                Grip::Body => CursorIcon::Grab,
                Grip::Head | Grip::Tail => CursorIcon::ResizeHorizontal,
            });
        }
        let body = draw::clip(ui, rect, scale, &caption, highlight);
        let response = match caption.misfit() {
            // On a narrow Clip there is no room for its words.
            Some(misfit) => response.on_hover_text(misfit),
            None => response,
        };
        if let Some(why) = self.waveform(ui, drawn, track, clip, body) {
            response.on_hover_text(why);
        }
    }

    /// The waveform of a Clip on an audio Track, in as much of its `body` as is
    /// in sight. Returns why there is none, if it can't be made.
    fn waveform(
        &mut self,
        ui: &Ui,
        drawn: Drawn<'_>,
        track: &Track,
        clip: &Clip,
        body: Rect,
    ) -> Option<&str> {
        let Drawn { project, scale, .. } = drawn;
        if !track.kind.is_audio() {
            return None;
        }
        let sound = project.media_for(track.kind, &clip.source).ok()??;
        let placed = Placed {
            asset: sound.id,
            scale: Scale {
                left: scale.x(clip.start.checked_sub(clip.in_point)?),
                ..scale
            },
        };
        let room = draw::under_words(body);
        (self.waveforms).show(ui, room.intersect(ui.clip_rect()), placed)
    }

    /// Follows the drag under way: draws where it would leave the Clip, and
    /// on release asks for that. Outside `panel` it would leave it as it is.
    fn dragging(
        &mut self,
        ui: &mut Ui,
        drawn: Drawn<'_>,
        lanes: &[Lane],
        panel: Rect,
        out: &mut Outcome,
    ) {
        let Drawn { project, scale, .. } = drawn;
        let Some(drag) = self.drag else { return };
        let (released, down, at) = ui.input(|i| {
            (
                i.pointer.primary_released(),
                i.pointer.primary_down(),
                i.pointer.latest_pos(),
            )
        });
        let escaped = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // Let go elsewhere, such as with the panel hidden: nothing happens.
        if escaped || !(released || down) {
            self.drag = None;
            return;
        }
        let Some(at) = at.filter(|&at| panel.contains(at)) else {
            if released {
                self.drag = None;
            }
            return;
        };
        let lane = lanes
            .iter()
            .find(|lane| lane.area.y_range().contains(at.y))
            .map(|lane| lane.track);
        let planned = drag.plan(project, self.pointer(ui, scale, at.x, lane));
        if released {
            self.drag = None;
            out.edits
                .extend(planned.and_then(|planned| planned.edit(drag.grip, project)));
        } else if let Some(planned) = planned {
            let edge = planned.edge.map(|edge| scale.x(edge));
            let ghost = |track: TrackId, clip: &Clip, edge| {
                if let Some(lane) = lanes.iter().find(|lane| lane.track == track) {
                    draw::ghost(ui, draw::clip_box(scale, clip, lane.area), edge);
                }
            };
            ghost(planned.track, &planned.clip, edge);
            if let Some((track, linked)) = &planned.linked {
                ghost(*track, linked, None);
            }
        }
    }
}

/// The Tracks from the top lane down. The later video Track shows on top, so
/// it is drawn on top; the audio Tracks are under them, the first one nearest.
fn lanes_down(project: &Project) -> impl Iterator<Item = &Track> {
    let tracks = &project.timeline.tracks;
    let (video, audio) = (
        tracks.iter().rev().filter(|track| !track.kind.is_audio()),
        tracks.iter().filter(|track| track.kind.is_audio()),
    );
    video.chain(audio)
}

/// Every Track with its lane, under the ruler across `area`.
fn rows(project: &Project, area: Rect) -> impl Iterator<Item = (&Track, Lane)> {
    let mut top = area.top() + RULER;
    lanes_down(project).map(move |track| {
        let size = vec2(area.width(), lane_height(track.kind));
        let area = Rect::from_min_size(pos2(area.left(), top), size);
        top = area.bottom();
        let lane = Lane {
            track: track.id,
            area,
        };
        (track, lane)
    })
}

/// How high the ruler and the lanes are together.
fn height(project: &Project) -> f32 {
    let tracks = project.timeline.tracks.iter();
    RULER + tracks.map(|track| lane_height(track.kind)).sum::<f32>()
}

/// Selects `clip` once `response`, which is of it or of a handle on it, is
/// clicked or dragged, and opens its menu on a click with the other button.
fn picked(response: &Response, project: &Project, clip: &Clip, out: &mut Outcome) {
    if response.clicked() || response.secondary_clicked() || response.drag_started() {
        out.select = Some(Selection::Clip(clip.id));
        out.focused = true;
    }
    response.context_menu(|ui| menu::clip(ui, project, clip, out));
}

fn lane_id(ui: &Ui, track: TrackId) -> Id {
    ui.scope_id().with(("lane", track))
}

/// What a Track is called: its kind, numbered among those of that kind from
/// the lane where video and audio meet.
pub(crate) fn track_name(project: &Project, track: TrackId) -> String {
    let tracks = &project.timeline.tracks;
    let Some(at) = tracks.iter().position(|t| t.id == track) else {
        return format!("Track {track}");
    };
    let kind = tracks[at].kind;
    let alike = tracks[..=at].iter().filter(|t| t.kind.is_alike(kind));
    let name = if kind.is_audio() { "Audio" } else { "Video" };
    format!("{name} {}", alike.count())
}

/// Why `command` can't be: `blocking` is in the way, either of the Clip it is
/// about or of the one linked with that.
pub(crate) fn overlap(project: &Project, command: &Command, blocking: ClipId) -> Option<String> {
    let timeline = &project.timeline;
    let (track, there) = timeline.clip(blocking)?;
    let time = |time| timecode::format(time, project.edit_rate);
    let there = format!(
        "would overlap Clip {blocking}, “{}”, which is on {} from {} to {}",
        source_name(project, &there.source),
        track_name(project, track),
        time(there.start),
        time(there.end()?),
    );
    let asked = match command {
        Command::MoveClip { clip, .. } | Command::TrimClip { clip, .. } => timeline.clip(*clip),
        _ => None,
    };
    // One is in the way only of those on Tracks of its kind.
    let kind = |track| Some(timeline.track(track).ok()?.kind);
    let linked = asked
        .filter(|(of, _)| {
            !kind(*of)
                .zip(kind(track))
                .is_some_and(|(a, b)| a.is_alike(b))
        })
        .and_then(|(_, asked)| asked.linked);
    Some(match linked {
        Some(linked) => format!("Clip {linked}, which is linked with it, {there}"),
        None => format!("it {there}"),
    })
}
