//! Playback in the Preview Viewport: the selected Shot's selected Take plays
//! on a stream of its own, and the viewport's keys pause, step and seek it.
//! It is a client like every other panel: the session lives in the engine and
//! this only asks for it and follows what the engine says. Playback never
//! changes the project or its revision.

use std::collections::VecDeque;

use studio_core::api::{Command, Event, Reply};
use studio_core::{
    ClipSource, FrameStreamId, PlaybackSource, Project, ProjectId, Rational, ShotId, TakeId,
};

use crate::selection::Selection;

/// The Shot and Take the viewport wants playing, in one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    project: ProjectId,
    shot: ShotId,
    take: TakeId,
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
    /// End: seek to the last frame of the Take.
    End,
}

/// Playback of the selected Shot's Take in the Preview Viewport.
#[derive(Debug)]
pub(crate) struct PlaybackUi {
    /// The Shot and Take the viewport wants playing.
    target: Option<Target>,
    /// Starts asked for whose `PlaybackStarted` reply has not arrived yet,
    /// oldest first.
    pending: VecDeque<Target>,
    /// The stream of the running session, once the engine has named it.
    stream: Option<FrameStreamId>,
    /// Whether the running session is paused.
    paused: bool,
    /// Where the session last said it was, or where it was asked to go.
    position: Rational,
    /// A frame step asked for while playing: the pause it needs is under
    /// way, and once it replies, this many frames from where it paused are
    /// seeked.
    pending_step: Option<i32>,
}

impl PlaybackUi {
    pub(crate) fn new() -> PlaybackUi {
        PlaybackUi {
            target: None,
            pending: VecDeque::new(),
            stream: None,
            paused: false,
            position: Rational::ZERO,
            pending_step: None,
        }
    }

    /// The stream of the running playback, if one is running.
    pub(crate) fn stream(&self) -> Option<FrameStreamId> {
        self.stream
    }

    /// Makes playback match the selection: starts the selected Shot's
    /// selected Take when that changed, stopping the one it replaces, and
    /// stops playback when there is nothing to play. Returns the commands
    /// for the engine.
    pub(crate) fn sync(
        &mut self,
        open: Option<(ProjectId, &Project)>,
        selection: Selection,
    ) -> Vec<Command> {
        let desired = open.and_then(|(project, data)| desired(project, data, selection));
        if desired == self.target {
            return Vec::new();
        }
        let mut commands = Vec::new();
        if let Some(stream) = self.stream.take()
            && let Some(target) = self.target
        {
            commands.push(Command::StopPlayback {
                project: target.project,
                stream,
            });
        }
        self.paused = false;
        self.position = Rational::ZERO;
        self.pending_step = None;
        self.target = desired;
        if let Some(target) = desired {
            self.pending.push_back(target);
            commands.push(Command::StartPlayback {
                project: target.project,
                source: PlaybackSource::Shot {
                    shot: target.shot,
                    take: Some(target.take),
                },
                start: Rational::ZERO,
                range: None,
                looping: false,
                paused: false,
            });
        }
        commands
    }

    /// Stops the running playback, as when the project closes, and forgets
    /// what this viewport held of it.
    pub(crate) fn stop(&mut self) -> Option<Command> {
        let command = match (self.stream.take(), self.target) {
            (Some(stream), Some(target)) => Some(Command::StopPlayback {
                project: target.project,
                stream,
            }),
            _ => None,
        };
        self.target = None;
        self.paused = false;
        self.position = Rational::ZERO;
        self.pending_step = None;
        self.pending.clear();
        command
    }

    /// Forgets a session that the engine no longer runs on `stream`.
    pub(crate) fn not_running(&mut self, stream: FrameStreamId) {
        if self.stream == Some(stream) {
            self.clear_active();
        }
    }

    /// The engine refused to start a playback of `source` for `project`, so
    /// that start is no longer pending.
    pub(crate) fn start_refused(&mut self, project: ProjectId, source: &PlaybackSource) {
        let PlaybackSource::Shot {
            shot,
            take: Some(take),
        } = source
        else {
            return;
        };
        let failed = Target {
            project,
            shot: *shot,
            take: *take,
        };
        if let Some(at) = self.pending.iter().position(|pending| *pending == failed) {
            self.pending.remove(at);
        }
    }

    /// Takes in what an event says, if it is about the running stream.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::PlaybackStarted { stream, .. } if self.stream == Some(*stream) => {
                self.paused = false;
            }
            Event::PlaybackPosition { stream, pts, .. } if self.stream == Some(*stream) => {
                self.position = *pts;
            }
            Event::PlaybackPaused { stream, pts, .. } if self.stream == Some(*stream) => {
                self.paused = true;
                self.position = *pts;
            }
            Event::PlaybackStopped { stream, .. } if self.stream == Some(*stream) => {
                self.clear_active();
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
                if Some(started) == self.target && self.stream.is_none() {
                    self.stream = Some(*stream);
                    self.paused = false;
                    self.position = Rational::ZERO;
                    self.pending_step = None;
                } else {
                    // The selection moved on while this start was under way.
                    commands.push(Command::StopPlayback {
                        project: started.project,
                        stream: *stream,
                    });
                }
            }
            Reply::PlaybackPaused { stream, pts } if self.stream == Some(*stream) => {
                self.paused = true;
                self.position = *pts;
                if let Some(steps) = self.pending_step.take()
                    && let Some(target) = self.target
                    && let Some(time) = stepped(project, target, *pts, steps)
                {
                    self.position = time;
                    commands.push(Command::SeekPlayback {
                        project: target.project,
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
            Reply::PlaybackSeeked { .. } => {}
            Reply::PlaybackStopped { stream } if self.stream == Some(*stream) => {
                self.clear_active();
            }
            _ => {}
        }
        commands
    }

    /// What `key` asks of the running playback.
    pub(crate) fn key(&mut self, project: &Project, key: PlaybackKey) -> Vec<Command> {
        let (Some(target), Some(stream)) = (self.target, self.stream) else {
            return Vec::new();
        };
        match key {
            PlaybackKey::Toggle => {
                if self.pending_step.is_some() {
                    // A pause asked for by a frame step is under way.
                    Vec::new()
                } else if self.paused {
                    vec![Command::ResumePlayback {
                        project: target.project,
                        stream,
                    }]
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
                    let Some(time) = stepped(project, target, self.position, steps) else {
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
                let Some(time) = last_frame(project, target) else {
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

    fn clear_active(&mut self) {
        self.stream = None;
        self.paused = false;
        self.pending_step = None;
    }
}

/// The Shot and selected Take `selection` asks to play in `data`.
fn desired(project: ProjectId, data: &Project, selection: Selection) -> Option<Target> {
    let shot = selection.shot()?;
    let take = data.storyboard.shot(shot)?.selected_take?;
    Some(Target {
        project,
        shot,
        take,
    })
}

/// One frame at the project's Edit Rate.
fn frame_time(project: &Project) -> Option<Rational> {
    let rate = project.edit_rate;
    Rational::new(i64::from(rate.den()), rate.num()).ok()
}

/// `pts` moved by `steps` frames, kept within the Take.
fn stepped(project: &Project, target: Target, pts: Rational, steps: i32) -> Option<Rational> {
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

/// The last frame of the Take: one frame before the first frame at or past
/// its whole length.
fn last_frame(project: &Project, target: Target) -> Option<Rational> {
    let duration = project.whole_length(&ClipSource::Shot {
        shot: target.shot,
        pinned_take: Some(target.take),
    });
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
