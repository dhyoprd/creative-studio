//! Live playback sessions: which belong to which project, and publishing
//! their positions and ends on the event bus.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use crate::api::Event;
use crate::error::Error;
use crate::events::EventBus;
use crate::frame_subscriptions::FrameSubscriptions;
use crate::model::ProjectId;
use crate::playback::{
    PlaybackError, PlaybackObserver, PlaybackRequest, PlaybackSession, PlaybackSound,
    PlaybackStopReason, SoundLevels,
};
use crate::preview::FrameStreamId;
use crate::time::Rational;
use crate::writer::WriterClient;

/// Every playback in progress, by its frame stream.
pub(crate) struct Playbacks {
    events: EventBus,
    sessions: Mutex<BTreeMap<FrameStreamId, Live>>,
    /// Held while a session is given a new plan.
    replanning: Mutex<()>,
    /// The subscriptions viewing each stream's frames.
    frames: Arc<FrameSubscriptions>,
}

/// One playback in progress, and the project it belongs to.
struct Live {
    project: ProjectId,
    /// The request the session was started from.
    request: PlaybackRequest,
    /// The writer that replans the session as the project changes.
    writer: WriterClient,
    session: Arc<dyn PlaybackSession>,
}

impl Playbacks {
    /// An empty manager publishing to `events`, replanning live sessions as
    /// their project changes and ending their frame subscriptions when they
    /// stop.
    pub(crate) fn new(events: EventBus, frames: Arc<FrameSubscriptions>) -> Arc<Self> {
        let playbacks = Arc::new(Playbacks {
            events,
            sessions: Mutex::new(BTreeMap::new()),
            replanning: Mutex::new(()),
            frames,
        });
        let weak = Arc::downgrade(&playbacks);
        let receiver = playbacks.events.subscribe();
        thread::Builder::new()
            .name("studio-playback-replan".to_owned())
            .spawn(move || {
                for event in receiver {
                    let Event::Changed { project, .. } = event else {
                        continue;
                    };
                    let Some(playbacks) = weak.upgrade() else {
                        break;
                    };
                    playbacks.replan(project);
                }
            })
            .expect("a thread for playback replanning");
        playbacks
    }

    /// The observer of `project`'s playbacks: it publishes positions and,
    /// once a session stops, forgets it and publishes its end.
    pub(crate) fn observer(self: &Arc<Self>, project: ProjectId) -> Arc<dyn PlaybackObserver> {
        Arc::new(LiveObserver {
            playbacks: Arc::clone(self),
            project,
        })
    }

    /// Keeps `session` as live for `project`, under its stream.
    pub(crate) fn insert(
        &self,
        project: ProjectId,
        request: PlaybackRequest,
        session: Arc<dyn PlaybackSession>,
        writer: WriterClient,
    ) {
        let stream = session.stream();
        self.sessions().insert(
            stream,
            Live {
                project,
                request,
                writer,
                session,
            },
        );
    }

    /// The live session on `stream`, which must belong to `project`.
    pub(crate) fn session(
        &self,
        project: ProjectId,
        stream: FrameStreamId,
    ) -> Result<Arc<dyn PlaybackSession>, Error> {
        self.sessions()
            .get(&stream)
            .filter(|live| live.project == project)
            .map(|live| Arc::clone(&live.session))
            .ok_or(Error::PlaybackNotRunning { stream })
    }

    /// Forgets the session on `stream`, which has stopped.
    pub(crate) fn finish(&self, stream: FrameStreamId) {
        self.sessions().remove(&stream);
    }

    /// Stops every playback of `project` for `reason`, as when the project
    /// closes. The sessions lock is released before each session is stopped,
    /// so its observer may call back into this manager.
    pub(crate) fn stop_project(&self, project: ProjectId, reason: PlaybackStopReason) {
        let sessions: Vec<Arc<dyn PlaybackSession>> = {
            let mut live = self.sessions();
            let streams: Vec<FrameStreamId> = live
                .iter()
                .filter(|(_, entry)| entry.project == project)
                .map(|(stream, _)| *stream)
                .collect();
            streams
                .into_iter()
                .filter_map(|stream| live.remove(&stream))
                .map(|entry| entry.session)
                .collect()
        };
        for session in sessions {
            // A session that already stopped has announced itself.
            let _ = session.stop(reason.clone());
        }
    }

    /// Has the session on `stream` start over at its end, or stop there.
    pub(crate) fn set_looping(
        &self,
        project: ProjectId,
        stream: FrameStreamId,
        looping: bool,
    ) -> Result<(), PlaybackError> {
        let live = |live: &&mut Live| live.project == project;
        (self.sessions().get_mut(&stream).filter(live))
            .ok_or(PlaybackError::NotRunning)?
            .request
            .looping = looping;
        self.replan_session(project, stream)
    }

    /// Replans each live playback of `project` as of the current revision.
    fn replan(&self, project: ProjectId) {
        let of_project = |(stream, live): (&FrameStreamId, &Live)| {
            (live.project == project
                && !matches!(
                    live.request.source,
                    crate::playback::PlaybackSource::VoiceSample { .. }
                ))
            .then_some(*stream)
        };
        let streams = Vec::from_iter(self.sessions().iter().filter_map(of_project));
        for stream in streams {
            // One that can't play on has announced its stop.
            let _ = self.replan_session(project, stream);
        }
    }

    /// Replans the session on `stream` by its request and the project as they
    /// are now, or stops it if it can no longer play. The sessions lock is
    /// dropped before planning or calling the session.
    fn replan_session(
        &self,
        project: ProjectId,
        stream: FrameStreamId,
    ) -> Result<(), PlaybackError> {
        // So that no older plan comes after a newer one.
        let _one_at_a_time = lock(&self.replanning);
        let (mut request, session, writer) = {
            let sessions = self.sessions();
            let Some(live) = sessions.get(&stream).filter(|l| l.project == project) else {
                return Err(PlaybackError::NotRunning);
            };
            let session = Arc::clone(&live.session);
            (live.request.clone(), session, live.writer.clone())
        };
        // `update_plan` keeps the session's current playhead and does not use
        // `plan.start`; give planning a start that cannot be rejected as past
        // the end after an edit shortened the source.
        request.start = request.range.map_or(Rational::ZERO, |range| range.start);
        let updated = match writer.plan_playback(None, request) {
            Ok(plan) if self.is_live(project, stream, &session) => session.update_plan(plan),
            Ok(_) => Err(PlaybackError::NotRunning),
            Err(error) => Err(PlaybackError::Failed {
                reason: error.to_string(),
            }),
        };
        if let Err(PlaybackError::Failed { reason }) = &updated {
            let reason = reason.clone();
            let reason = PlaybackStopReason::Failed { reason };
            self.stop_if_live(project, stream, &session, reason);
        }
        updated
    }

    /// Whether `session` is still the live session on `stream` of `project`.
    fn is_live(
        &self,
        project: ProjectId,
        stream: FrameStreamId,
        session: &Arc<dyn PlaybackSession>,
    ) -> bool {
        self.sessions()
            .get(&stream)
            .is_some_and(|live| live.project == project && Arc::ptr_eq(&live.session, session))
    }

    /// Stops `session` for `reason`, unless it is no longer live.
    fn stop_if_live(
        &self,
        project: ProjectId,
        stream: FrameStreamId,
        session: &Arc<dyn PlaybackSession>,
        reason: PlaybackStopReason,
    ) {
        if self.is_live(project, stream, session) {
            // A session that already stopped has announced itself.
            let _ = session.stop(reason);
        }
    }

    fn sessions(&self) -> MutexGuard<'_, BTreeMap<FrameStreamId, Live>> {
        lock(&self.sessions)
    }
}

/// Every update of what is locked here is a single one.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The observer of one project's playbacks: it publishes to the event bus
/// and keeps the live map current.
struct LiveObserver {
    playbacks: Arc<Playbacks>,
    project: ProjectId,
}

impl PlaybackObserver for LiveObserver {
    fn position(&self, stream: FrameStreamId, pts: Rational, levels: Option<SoundLevels>) {
        self.playbacks.events.publish(&Event::PlaybackPosition {
            project: self.project,
            stream,
            pts,
            levels,
        });
    }

    fn sound(&self, stream: FrameStreamId, sound: PlaybackSound) {
        self.playbacks.events.publish(&Event::PlaybackSound {
            project: self.project,
            stream,
            sound,
        });
    }

    fn stopped(&self, stream: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64) {
        self.playbacks.finish(stream);
        self.playbacks.frames.end_stream(stream);
        self.playbacks.events.publish(&Event::PlaybackStopped {
            project: self.project,
            stream,
            reason,
            dropped_frames,
        });
    }
}
