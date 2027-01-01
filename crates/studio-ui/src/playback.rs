//! Playback in the Preview Viewport. It plays the selected Shot's selected
//! Take, or the Timeline when a Clip is selected or the Timeline has focus,
//! until the user plays or looks at another Take or an Asset. The viewport's
//! transport and keys pause, loop, step and seek it. It is a client like every
//! other panel: the session lives in the engine and this only asks for it and
//! follows what the engine says. Playback never changes the project or its
//! revision.

use std::collections::{BTreeMap, VecDeque};

use studio_core::api::{Command, Event, Reply};
use studio_core::{
    Asset, FrameStreamId, PlaybackSound, PlaybackSource, Project, ProjectId, Rational,
    SeenAndHeard, SilentReason,
};

use crate::selection::Selection;

/// What the viewport wants playing, in one project. A Take is always named.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    project: ProjectId,
    source: PlaybackSource,
}

impl Target {
    fn is_timeline(&self) -> bool {
        self.source == PlaybackSource::Timeline
    }

    /// Whether `project` still has it.
    fn is_in(&self, project: &Project) -> bool {
        SeenAndHeard::of(project, &self.source).is_ok()
    }
}

/// Whether what plays has sound that can be heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sound<'a> {
    Heard,
    /// It has one, but not one that can be read.
    Unreadable {
        note: &'a str,
    },
}

/// Something the user looks at instead of what the selection plays, until that
/// is something else or they select again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Visit {
    target: Target,
    instead_of: Option<Target>,
}

/// A start asked for whose `PlaybackStarted` reply has not arrived yet.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingStart {
    target: Target,
    paused: bool,
    looping: bool,
}

/// Where the user wants a session that isn't there yet, and whether it is to
/// play from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wish {
    time: Rational,
    plays: bool,
}

/// What a playback key in the viewport asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaybackKey {
    /// Space: pause when playing, resume when paused.
    Toggle,
    /// ArrowLeft or ArrowRight: step by this many frames.
    Step(i32),
    /// Home: seek to the start.
    Home,
    /// End: seek to the last frame of the Take or Timeline.
    End,
}

/// Playback of the selected Shot's Take or the Timeline in the Preview
/// Viewport.
#[derive(Debug)]
pub(crate) struct PlaybackUi {
    /// The Shot and Take, or the Timeline, the viewport wants playing.
    target: Option<Target>,
    /// What the selection plays.
    selected: Option<Target>,
    /// What the user looks at instead, if anything.
    visit: Option<Visit>,
    /// Starts asked for whose `PlaybackStarted` reply has not arrived yet,
    /// oldest first.
    pending: VecDeque<PendingStart>,
    /// The stream of the running session, once the engine has named it.
    stream: Option<FrameStreamId>,
    /// The stream of the target's last session, once that is over. Its last
    /// frame stays on screen until there is something else to show.
    ended: Option<FrameStreamId>,
    /// Whether the running session is paused, or the one that is starting is
    /// to be.
    paused: bool,
    /// Where the session last said it was, or where it was asked to go.
    position: Rational,
    /// A frame step asked for while playing: the pause it needs is under
    /// way, and once it replies, this many frames from where it paused are
    /// seeked.
    pending_step: Option<i32>,
    /// Seeks to where the user pointed whose reply has not arrived yet; until
    /// they all have, positions reported for older frames are ignored.
    pending_seeks: u32,
    /// What was asked of a session before it had a stream. It is done once it
    /// has.
    wish: Option<Wish>,
    /// What was asked of a session that was over by then. The next one starts
    /// like that.
    missed: Option<Wish>,
    /// Whether what plays starts over at its end.
    looping: bool,
    /// Whether the sound of a session is heard, as the engine said last. It may
    /// say so before it names the stream of a new session.
    sounds: BTreeMap<FrameStreamId, PlaybackSound>,
}

impl PlaybackUi {
    pub(crate) fn new() -> PlaybackUi {
        PlaybackUi {
            target: None,
            selected: None,
            visit: None,
            pending: VecDeque::new(),
            stream: None,
            ended: None,
            paused: false,
            position: Rational::ZERO,
            pending_step: None,
            pending_seeks: 0,
            wish: None,
            missed: None,
            looping: false,
            sounds: BTreeMap::new(),
        }
    }

    /// The stream of the running playback, if one is running.
    pub(crate) fn stream(&self) -> Option<FrameStreamId> {
        self.stream
    }

    /// The stream still holding the last frame of a playback that is over,
    /// if none is running.
    pub(crate) fn ended_stream(&self) -> Option<FrameStreamId> {
        match self.stream {
            Some(_) => None,
            None => self.ended,
        }
    }

    /// The stream of what plays or last played.
    fn last_stream(&self) -> Option<FrameStreamId> {
        self.stream.or(self.ended)
    }

    /// Whether the viewport has a playback target to control, running or
    /// stopped.
    pub(crate) fn has_target(&self) -> bool {
        self.target.is_some()
    }

    /// Whether it plays now, or will once the engine has started it.
    pub(crate) fn is_playing(&self) -> bool {
        (self.stream.is_some() || !self.pending.is_empty()) && !self.paused
    }

    pub(crate) fn is_looping(&self) -> bool {
        self.looping
    }

    /// Where playback last said it was, or where it was asked to go.
    pub(crate) fn position(&self) -> Rational {
        self.position
    }

    /// How long what the viewport plays lasts, in `project`.
    pub(crate) fn length(&self, project: &Project) -> Option<Rational> {
        self.target.as_ref().map(|target| length(project, target))
    }

    /// The last frame of what the viewport plays, in `project`.
    pub(crate) fn last_frame(&self, project: &Project) -> Option<Rational> {
        last_frame(project, self.target.as_ref()?)
    }

    /// What the viewport plays.
    pub(crate) fn source(&self) -> Option<PlaybackSource> {
        self.target.as_ref().map(|target| target.source.clone())
    }

    /// The Asset that is heard, if what the viewport plays has no picture.
    pub(crate) fn heard_alone<'a>(&self, project: &'a Project) -> Option<&'a Asset> {
        let played = SeenAndHeard::of(project, &self.source()?).ok()??;
        played.sound.filter(|_| played.picture.is_none())
    }

    /// The sound of what the viewport plays, if it has any.
    pub(crate) fn sound<'a>(&self, project: &'a Project) -> Option<Sound<'a>> {
        let Some(played) = SeenAndHeard::of(project, &self.source()?).ok()? else {
            return project.is_timeline_heard().then_some(Sound::Heard);
        };
        if played.sound.is_some() {
            return Some(Sound::Heard);
        }
        let note = played.picture?.spec.unreadable_sound()?;
        Some(Sound::Unreadable { note })
    }

    /// Why nothing is heard of what plays, or last played, although it has
    /// sound.
    pub(crate) fn silence(&self) -> Option<&SilentReason> {
        match self.sounds.get(&self.last_stream()?)? {
            PlaybackSound::Silent { reason } => Some(reason),
            PlaybackSound::Heard => None,
        }
    }

    /// Has what plays start over at its end from now on, or stop there.
    pub(crate) fn set_looping(&mut self, looping: bool) -> Option<Command> {
        self.looping = looping;
        self.loop_command(looping)
    }

    fn loop_command(&self, looping: bool) -> Option<Command> {
        Some(Command::SetPlaybackLoop {
            project: self.target.as_ref()?.project,
            stream: self.stream?,
            looping,
        })
    }

    /// Where the Timeline playback is, if the running session plays the
    /// Timeline.
    pub(crate) fn timeline_position(&self) -> Option<Rational> {
        self.timeline_stream().map(|_| self.position)
    }

    /// The stream of the running session, if it plays the Timeline.
    pub(crate) fn timeline_stream(&self) -> Option<FrameStreamId> {
        let is_timeline = self.target.as_ref().is_some_and(Target::is_timeline);
        self.stream.filter(|_| is_timeline)
    }

    /// Makes playback match the selection: starts the Timeline when a Clip
    /// is selected or the Timeline has focus and has Clips, otherwise the
    /// selected Shot's selected Take, unless the user went to look at
    /// something else, stopping the one it replaces, and
    /// stops playback when there is nothing to play. Returns the commands
    /// for the engine.
    pub(crate) fn sync(
        &mut self,
        open: Option<(ProjectId, &Project)>,
        selection: Selection,
        timeline_focused: bool,
        timeline_playhead: Rational,
    ) -> Vec<Command> {
        let (selected, project) = match open {
            Some((project, data)) => (
                desired(project, data, selection, timeline_focused),
                Some(data),
            ),
            None => (None, None),
        };
        self.selected = selected.clone();
        self.visit = self.visit.take().filter(|visit| {
            visit.instead_of == selected && project.is_some_and(|p| visit.target.is_in(p))
        });
        let desired = self
            .visit
            .as_ref()
            .map(|visit| visit.target.clone())
            .or(selected);
        if desired == self.target {
            let (Some(wish), Some(target), Some(project)) = (self.missed.take(), desired, project)
            else {
                return Vec::new();
            };
            return vec![self.start_playback(project, target, wish.time, !wish.plays)];
        }
        let mut commands: Vec<_> = self.leave().into_iter().collect();
        self.target = desired.clone();
        if let Some(target) = desired {
            let Some(project) = project else {
                return commands;
            };
            let start = match target.is_timeline() {
                true => clamp_time(project, &target, timeline_playhead),
                false => Rational::ZERO,
            };
            commands.push(self.start_playback(project, target, start, false));
        }
        commands
    }

    /// Stops the running playback, as when the project closes, and forgets
    /// what this viewport held of it.
    pub(crate) fn stop(&mut self) -> Option<Command> {
        let command = self.leave();
        self.visit = None;
        self.pending.clear();
        command
    }

    /// Forgets the target, and stops its playback if it is running.
    fn leave(&mut self) -> Option<Command> {
        let command = match (self.stream.take(), self.target.take()) {
            (Some(stream), Some(target)) => Some(Command::StopPlayback {
                project: target.project,
                stream,
            }),
            _ => None,
        };
        self.forget_ended();
        self.position = Rational::ZERO;
        self.reset_controls();
        command
    }

    /// Shows the Frame of `source` at `time` or the first one after it, and
    /// stays there. What the selection plays is back once that changes or the
    /// user selects again.
    pub(crate) fn look(
        &mut self,
        id: ProjectId,
        project: &Project,
        source: PlaybackSource,
        time: Rational,
    ) -> Vec<Command> {
        let (target, mut commands) = self.visit(id, source);
        commands.extend(self.go_to(project, target, frame_from(project, time)));
        commands
    }

    /// Plays `source` from its start, for as long as [`Self::look`] shows one.
    pub(crate) fn play(
        &mut self,
        id: ProjectId,
        project: &Project,
        source: PlaybackSource,
    ) -> Vec<Command> {
        let (target, mut commands) = self.visit(id, source);
        let Some(stream) = self.stream else {
            commands.extend(self.begin(project, target, Rational::ZERO, true));
            return commands;
        };
        self.paused = false;
        commands.push(self.seek_to(project, &target, stream, Rational::ZERO));
        // It may be paused, or be about to.
        commands.push(Command::ResumePlayback {
            project: id,
            stream,
        });
        commands
    }

    /// Has the viewport play `source` instead of what the selection plays, and
    /// returns what stops the one before.
    fn visit(&mut self, project: ProjectId, source: PlaybackSource) -> (Target, Vec<Command>) {
        let target = Target { project, source };
        let mut commands = Vec::new();
        if self.target.as_ref() != Some(&target) {
            commands.extend(self.leave());
            self.target = Some(target.clone());
        }
        self.visit = Some(Visit {
            target: target.clone(),
            instead_of: self.selected.clone(),
        });
        (target, commands)
    }

    /// Goes to `time` and plays on from there, or stays there if it is paused
    /// or over.
    pub(crate) fn seek(&mut self, project: &Project, time: Rational) -> Vec<Command> {
        let Some(target) = self.target.clone() else {
            return Vec::new();
        };
        match self.stream {
            Some(stream) => vec![self.seek_to(project, &target, stream, time)],
            None => {
                let plays = self.is_playing();
                Vec::from_iter(self.begin(project, target, time, plays))
            }
        }
    }

    /// Has the session of `target` that is starting be at `time` and play from
    /// there, or stay, or else starts one.
    fn begin(
        &mut self,
        project: &Project,
        target: Target,
        time: Rational,
        plays: bool,
    ) -> Option<Command> {
        if !self.pending.iter().any(|pending| pending.target == target) {
            return Some(self.start_playback(project, target, time, !plays));
        }
        let time = clamp_time(project, &target, time);
        self.position = time;
        self.paused = !plays;
        self.wish = Some(Wish { time, plays });
        None
    }

    /// Sends the session of `target`, on `stream`, to `time`.
    fn seek_to(
        &mut self,
        project: &Project,
        target: &Target,
        stream: FrameStreamId,
        time: Rational,
    ) -> Command {
        let time = clamp_time(project, target, time);
        self.position = time;
        self.pending_step = None;
        self.pending_seeks = self.pending_seeks.saturating_add(1);
        Command::SeekPlayback {
            project: target.project,
            stream,
            time,
        }
    }

    /// The user turned to the Timeline, which plays again if something else
    /// was played or looked at instead.
    pub(crate) fn back_to_timeline(&mut self) {
        let instead_of = |visit: &Visit| visit.instead_of.as_ref().is_some_and(Target::is_timeline);
        self.visit = self.visit.take().filter(|visit| !instead_of(visit));
    }

    /// The user selected something, be it what was selected before.
    pub(crate) fn end_visit(&mut self) {
        self.visit = None;
    }

    /// Forgets a session that the engine no longer runs on `stream`.
    pub(crate) fn not_running(&mut self, stream: FrameStreamId) {
        if self.stream == Some(stream) {
            self.clear_active();
        }
    }

    /// The engine refused to start a playback of `source` for `project`, so
    /// that start is no longer pending.
    pub(crate) fn start_refused(&mut self, project: ProjectId, source: PlaybackSource) {
        let failed = Target { project, source };
        if let Some(at) = self
            .pending
            .iter()
            .position(|pending| pending.target == failed)
        {
            self.pending.remove(at);
        }
        if self.stream.is_none()
            && failed.is_timeline()
            && !self
                .pending
                .iter()
                .any(|pending| pending.target.is_timeline())
        {
            self.wish = None;
        }
        if self.stream.is_none() && self.target == Some(failed) {
            self.paused = false;
            self.pending_step = None;
        }
    }

    /// Takes in what an event says, if it is about the running stream.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::PlaybackPosition { stream, pts, .. }
                if self.stream == Some(*stream) && self.pending_seeks == 0 =>
            {
                self.position = *pts;
            }
            Event::PlaybackPaused { stream, pts, .. } if self.stream == Some(*stream) => {
                let was_paused = self.paused;
                self.paused = true;
                if !was_paused && self.pending_seeks == 0 {
                    self.position = *pts;
                }
            }
            Event::PlaybackSound { stream, sound, .. } => {
                self.sounds.insert(*stream, sound.clone());
            }
            Event::PlaybackStopped { stream, .. } => {
                if self.stream == Some(*stream) {
                    self.clear_active();
                }
                // What the viewport shows the end of still says why it was
                // silent.
                let ended = self.ended;
                self.sounds
                    .retain(|of, _| of != stream || ended == Some(*of));
            }
            _ => {}
        }
    }

    /// Takes in a reply, returning any command it calls for, such as the seek
    /// a frame step paused for.
    pub(crate) fn replied(&mut self, reply: &Reply, project: &Project) -> Vec<Command> {
        let mut commands = Vec::new();
        match reply {
            Reply::PlaybackStarted { stream } => {
                let Some(started) = self.pending.pop_front() else {
                    if self.stream == Some(*stream) {
                        self.paused = false;
                    }
                    return commands;
                };
                if Some(&started.target) == self.target.as_ref() && self.stream.is_none() {
                    self.stream = Some(*stream);
                    self.paused = started.paused;
                    self.pending_step = None;
                    if started.looping != self.looping {
                        commands.extend(self.loop_command(self.looping));
                    }
                    if let Some(wish) = self.wish.take() {
                        commands.extend(self.granted(project, started, *stream, wish));
                    }
                } else {
                    // The selection moved on while this start was under way.
                    commands.push(Command::StopPlayback {
                        project: started.target.project,
                        stream: *stream,
                    });
                }
            }
            Reply::PlaybackPaused { stream, pts } if self.stream == Some(*stream) => {
                let was_paused = self.paused;
                self.paused = true;
                if !was_paused && self.pending_seeks == 0 {
                    self.position = *pts;
                }
                if let Some(steps) = self.pending_step.take()
                    && let Some(target) = self.target.as_ref()
                    && let Some(time) = stepped(project, target, *pts, steps)
                {
                    let project = target.project;
                    self.position = time;
                    commands.push(Command::SeekPlayback {
                        project,
                        stream: *stream,
                        time,
                    });
                }
            }
            Reply::PlaybackResumed { stream } if self.stream == Some(*stream) => {
                self.paused = false;
            }
            // The reply carries no position: PlaybackPosition events and the
            // request keep it.
            Reply::PlaybackSeeked { stream } if self.stream == Some(*stream) => {
                self.pending_seeks = self.pending_seeks.saturating_sub(1);
            }
            Reply::PlaybackStopped { stream } if self.stream == Some(*stream) => {
                self.clear_active();
            }
            _ => {}
        }
        commands
    }

    /// What brings the session on `stream`, which began as `started`, to what
    /// was asked for meanwhile.
    fn granted(
        &mut self,
        project: &Project,
        started: PendingStart,
        stream: FrameStreamId,
        wish: Wish,
    ) -> Vec<Command> {
        let id = started.target.project;
        self.paused = !wish.plays;
        let seek = self.seek_to(project, &started.target, stream, wish.time);
        let pause = Command::PausePlayback {
            project: id,
            stream,
        };
        let resume = Command::ResumePlayback {
            project: id,
            stream,
        };
        match (started.paused, wish.plays) {
            (false, false) => vec![pause, seek],
            (true, true) => vec![seek, resume],
            _ => vec![seek],
        }
    }

    /// Scrubs to `time`, pausing the session first when it is playing so the
    /// paused seek shows the exact frame, and nothing is heard of it. A scrub
    /// before the session has a stream either waits for the pending start or
    /// starts a paused one there.
    pub(crate) fn scrub(&mut self, project: &Project, time: Rational) -> Vec<Command> {
        let target = self.target.clone();
        target.map_or_else(Vec::new, |target| self.go_to(project, target, time))
    }

    /// Scrubs the Timeline, if that is what the viewport plays.
    pub(crate) fn scrub_timeline(&mut self, project: &Project, time: Rational) -> Vec<Command> {
        match self.target.as_ref().is_some_and(Target::is_timeline) {
            true => self.scrub(project, time),
            false => Vec::new(),
        }
    }

    /// Pauses the session of `target`, the one there is, at `time`.
    fn go_to(&mut self, project: &Project, target: Target, time: Rational) -> Vec<Command> {
        let Some(stream) = self.stream else {
            return Vec::from_iter(self.begin(project, target, time, false));
        };
        let seek = self.seek_to(project, &target, stream, time);
        if self.paused {
            return vec![seek];
        }
        self.paused = true;
        let pause = Command::PausePlayback {
            project: target.project,
            stream,
        };
        vec![pause, seek]
    }

    /// Restarts the Timeline playing from `playhead`, or from the start if
    /// that is its last frame, when the user focuses it and its playback had
    /// stopped.
    pub(crate) fn restart_timeline(
        &mut self,
        project: &Project,
        playhead: Rational,
    ) -> Vec<Command> {
        let Some(target) = self.target.clone() else {
            return Vec::new();
        };
        if !target.is_timeline()
            || self.stream.is_some()
            || self.pending.iter().any(|pending| pending.target == target)
        {
            return Vec::new();
        }
        let last = last_frame(project, &target);
        let from = if last.is_some_and(|last| playhead >= last) {
            Rational::ZERO
        } else {
            playhead
        };
        vec![self.start_playback(project, target, from, false)]
    }

    /// What `key` asks of the running playback. When a stopped playback
    /// still has a target, Space plays again from where it is, and the other
    /// keys start paused where they seek. At the last frame, Space plays from
    /// the start.
    pub(crate) fn key(&mut self, project: &Project, key: PlaybackKey) -> Vec<Command> {
        let Some(target) = self.target.clone() else {
            return Vec::new();
        };
        let Some(stream) = self.stream else {
            if self.pending.iter().any(|pending| pending.target == target) {
                if key == PlaybackKey::Toggle {
                    let (time, plays) = (self.position, !self.is_playing());
                    self.begin(project, target, time, plays);
                }
                return Vec::new();
            }
            let (time, paused) = match key {
                PlaybackKey::Toggle if self.at_end(project, &target) => (Rational::ZERO, false),
                PlaybackKey::Toggle => (self.position, false),
                PlaybackKey::Step(steps) => {
                    let Some(time) = stepped(project, &target, self.position, steps) else {
                        return Vec::new();
                    };
                    (time, true)
                }
                PlaybackKey::Home => (Rational::ZERO, true),
                PlaybackKey::End => {
                    let Some(time) = last_frame(project, &target) else {
                        return Vec::new();
                    };
                    (time, true)
                }
            };
            return vec![self.start_playback(project, target, time, paused)];
        };
        match key {
            PlaybackKey::Toggle => {
                if self.pending_step.is_some() {
                    // A pause asked for by a frame step is under way.
                    Vec::new()
                } else if self.paused {
                    let resume = Command::ResumePlayback {
                        project: target.project,
                        stream,
                    };
                    if self.at_end(project, &target) {
                        self.position = Rational::ZERO;
                        let rewind = Command::SeekPlayback {
                            project: target.project,
                            stream,
                            time: Rational::ZERO,
                        };
                        vec![rewind, resume]
                    } else {
                        vec![resume]
                    }
                } else {
                    vec![Command::PausePlayback {
                        project: target.project,
                        stream,
                    }]
                }
            }
            PlaybackKey::Step(steps) => {
                if self.paused {
                    self.pending_step = None;
                    let Some(time) = stepped(project, &target, self.position, steps) else {
                        return Vec::new();
                    };
                    self.position = time;
                    vec![Command::SeekPlayback {
                        project: target.project,
                        stream,
                        time,
                    }]
                } else if let Some(pending) = &mut self.pending_step {
                    *pending += steps;
                    Vec::new()
                } else {
                    self.pending_step = Some(steps);
                    vec![Command::PausePlayback {
                        project: target.project,
                        stream,
                    }]
                }
            }
            PlaybackKey::Home => {
                self.pending_step = None;
                self.position = Rational::ZERO;
                vec![Command::SeekPlayback {
                    project: target.project,
                    stream,
                    time: Rational::ZERO,
                }]
            }
            PlaybackKey::End => {
                self.pending_step = None;
                let Some(time) = last_frame(project, &target) else {
                    return Vec::new();
                };
                self.position = time;
                vec![Command::SeekPlayback {
                    project: target.project,
                    stream,
                    time,
                }]
            }
        }
    }

    /// Whether `target` is at its last frame, with nothing left to play.
    fn at_end(&self, project: &Project, target: &Target) -> bool {
        last_frame(project, target).is_some_and(|last| self.position >= last)
    }

    fn start_playback(
        &mut self,
        project: &Project,
        target: Target,
        time: Rational,
        paused: bool,
    ) -> Command {
        let start = clamp_time(project, &target, time);
        self.target = Some(target.clone());
        self.position = start;
        self.reset_controls();
        self.paused = paused;
        let looping = self.looping;
        self.pending.push_back(PendingStart {
            target: target.clone(),
            paused,
            looping,
        });
        Command::StartPlayback {
            project: target.project,
            source: target.source,
            start,
            range: None,
            looping,
            paused,
        }
    }

    fn forget_ended(&mut self) {
        if let Some(ended) = self.ended.take() {
            self.sounds.remove(&ended);
        }
    }

    fn clear_active(&mut self) {
        self.forget_ended();
        self.ended = self.stream.take();
        let missed = (self.pending_seeks > 0).then_some(Wish {
            time: self.position,
            plays: !self.paused,
        });
        self.reset_controls();
        self.missed = missed;
    }

    /// Forgets the pause, steps and scrubs asked of a session that is over or
    /// being replaced.
    fn reset_controls(&mut self) {
        self.paused = false;
        self.pending_step = None;
        self.pending_seeks = 0;
        self.wish = None;
        self.missed = None;
    }
}

/// The Timeline when a Clip is selected or the Timeline has focus and has
/// Clips, otherwise the selected Take of the selected Shot or Cue, in `data`.
fn desired(
    project: ProjectId,
    data: &Project,
    selection: Selection,
    timeline_focused: bool,
) -> Option<Target> {
    let clip_selected = selection.clip_in(data).is_some();
    let timeline_has_clips = data
        .timeline
        .tracks
        .iter()
        .any(|track| !track.clips.is_empty());
    if clip_selected || (timeline_focused && timeline_has_clips) {
        return Some(Target {
            project,
            source: PlaybackSource::Timeline,
        });
    }
    let owner = selection.owner()?;
    let take = data.owned(owner).ok()?.selected_take?;
    Some(Target {
        project,
        source: PlaybackSource::take_of(owner, Some(take)),
    })
}

/// One frame at the project's Edit Rate.
fn frame_time(project: &Project) -> Option<Rational> {
    let rate = project.edit_rate;
    Rational::new(i64::from(rate.den()), rate.num()).ok()
}

/// The first frame of `project` at or after `time`, or `time` itself if that is
/// beyond counting.
fn frame_from(project: &Project, time: Rational) -> Rational {
    let rate = project.edit_rate;
    let num = i128::from(time.num()) * i128::from(rate.num());
    let den = i128::from(time.den()) * i128::from(rate.den());
    let frames = (num + den - 1).div_euclid(den);
    let start = i64::try_from(frames * i128::from(rate.den())).ok();
    let start = start.and_then(|start| Rational::new(start, rate.num()).ok());
    start.unwrap_or(time)
}

/// `pts` moved by `steps` frames, kept within the Take or Timeline.
fn stepped(project: &Project, target: &Target, pts: Rational, steps: i32) -> Option<Rational> {
    let frame = frame_time(project)?;
    let offset = frame.checked_mul(Rational::whole(i64::from(steps)))?;
    let mut time = pts.checked_add(offset)?;
    if time < Rational::ZERO {
        time = Rational::ZERO;
    }
    if let Some(last) = last_frame(project, target)
        && time > last
    {
        time = last;
    }
    Some(time)
}

/// `time` kept within the source: no earlier than 0 and no later than the
/// last frame of the Take or Timeline.
fn clamp_time(project: &Project, target: &Target, time: Rational) -> Rational {
    let time = time.max(Rational::ZERO);
    match last_frame(project, target) {
        Some(last) if time > last => last,
        _ => time,
    }
}

/// The last frame of the Take, or of the Timeline, which ends with its last
/// stored Clip: one frame before the first frame at or past its whole length.
fn last_frame(project: &Project, target: &Target) -> Option<Rational> {
    last_frame_of(project, length(project, target))
}

/// How long `target` plays: the Timeline to the end of its last Clip.
fn length(project: &Project, target: &Target) -> Rational {
    match SeenAndHeard::of(project, &target.source) {
        Ok(Some(played)) => played.length(project),
        Ok(None) => (project.timeline.tracks.iter())
            .flat_map(|track| &track.clips)
            .filter_map(|clip| clip.end())
            .max()
            .unwrap_or(Rational::ZERO),
        // There is nothing to play.
        Err(_) => Rational::ZERO,
    }
}

/// The last frame of a duration at the project's Edit Rate.
fn last_frame_of(project: &Project, duration: Rational) -> Option<Rational> {
    let rate = project.edit_rate;
    let num = i128::from(duration.num()) * i128::from(rate.num());
    let den = i128::from(duration.den()) * i128::from(rate.den());
    let frames = if num <= 0 {
        1
    } else {
        ((num + den - 1) / den).max(1)
    };
    let last = i64::try_from((frames - 1) * i128::from(rate.den())).ok()?;
    Rational::new(last, rate.num()).ok()
}

#[cfg(test)]
mod tests {
    use studio_core::AssetId;

    use super::*;
    use crate::jobs::tests::project;

    const ID: ProjectId = ProjectId(1);

    fn image() -> Asset {
        Asset {
            correction: Default::default(),
            id: AssetId(1),
            name: "a.png".to_owned(),
            blob: studio_core::BlobHash::of(b"a"),
            spec: studio_core::MediaSpec::Image(studio_core::ImageSpec {
                width: 8,
                height: 8,
                codec: "png".to_owned(),
            }),
            user_media: true,
            made_with: Vec::new(),
        }
    }

    /// What the user asks for while the engine is starting it isn't lost, and
    /// whether it plays is theirs to say.
    #[test]
    fn what_is_asked_of_a_session_that_is_starting_is_done_once_it_has_started() {
        let project = Project {
            assets: vec![image()],
            ..project()
        };
        let source = PlaybackSource::Asset { asset: AssetId(1) };
        let half = Rational::new(1, 2).unwrap();
        let stream = FrameStreamId(1);
        let after = |ask: &dyn Fn(&mut PlaybackUi) -> Vec<Command>| {
            let mut playback = PlaybackUi::new();
            playback.play(ID, &project, source.clone());
            assert_eq!(ask(&mut playback), []);
            let asked = playback.is_playing();
            let commands = playback.replied(&Reply::PlaybackStarted { stream }, &project);
            assert_eq!(playback.is_playing(), asked);
            commands
        };
        let seek = |time| Command::SeekPlayback {
            project: ID,
            stream,
            time,
        };
        let pause = Command::PausePlayback {
            project: ID,
            stream,
        };

        let sought = after(&|playback| playback.seek(&project, half));
        let scrubbed = after(&|playback| playback.scrub(&project, half));
        let paused = after(&|playback| playback.key(&project, PlaybackKey::Toggle));
        let played = after(&|playback| {
            playback.scrub(&project, half);
            playback.play(ID, &project, source.clone())
        });

        assert_eq!(sought, [seek(half)]);
        assert_eq!(scrubbed, [pause.clone(), seek(half)]);
        assert_eq!(paused, [pause, seek(Rational::ZERO)]);
        assert_eq!(played, [seek(Rational::ZERO)]);
    }

    /// The session ran to its end just before the engine was asked to pause it
    /// at a Frame. The user still gets to see that Frame.
    #[test]
    fn a_place_asked_of_a_session_that_just_ended_is_gone_to_in_another() {
        let project = Project {
            assets: vec![image()],
            ..project()
        };
        let source = PlaybackSource::Asset { asset: AssetId(1) };
        let half = Rational::new(1, 2).unwrap();
        let sync = |playback: &mut PlaybackUi| {
            let open = Some((ID, &project));
            playback.sync(open, Selection::default(), false, Rational::ZERO)
        };
        let started = |stream| Reply::PlaybackStarted {
            stream: FrameStreamId(stream),
        };
        let mut playback = PlaybackUi::new();
        playback.look(ID, &project, source.clone(), Rational::ZERO);
        playback.replied(&started(1), &project);
        playback.replied(
            &Reply::PlaybackResumed {
                stream: FrameStreamId(1),
            },
            &project,
        );

        let asked = playback.look(ID, &project, source, half);
        assert!(matches!(
            asked[..],
            [Command::PausePlayback { .. }, Command::SeekPlayback { .. }]
        ));
        // Both are refused.
        playback.not_running(FrameStreamId(1));
        playback.not_running(FrameStreamId(1));

        let again = sync(&mut playback);
        assert!(
            matches!(
                again[..],
                [Command::StartPlayback { start, paused: true, .. }] if start == half
            ),
            "{again:?}"
        );
        assert_eq!(sync(&mut playback), [], "it is asked for once");
        playback.replied(&started(2), &project);
        assert_eq!(playback.stream(), Some(FrameStreamId(2)));
        playback.not_running(FrameStreamId(2));
        assert_eq!(sync(&mut playback), [], "nobody asked that one for a place");
    }
}
