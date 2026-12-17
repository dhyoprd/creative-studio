//! Live playback sessions: which belong to which project, and publishing
//! their positions and ends on the event bus.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::api::Event;
use crate::error::Error;
use crate::events::EventBus;
use crate::model::ProjectId;
use crate::playback::{PlaybackObserver, PlaybackRequest, PlaybackSession, PlaybackStopReason};
use crate::preview::FrameStreamId;
use crate::time::Rational;

/// Every playback in progress, by its frame stream.
pub(crate) struct Playbacks {
    events: EventBus,
    sessions: Mutex<BTreeMap<FrameStreamId, Live>>,
}

/// One playback in progress, and the project it belongs to.
struct Live {
    project: ProjectId,
    /// The request the session was started from.
    #[allow(dead_code)]
    request: PlaybackRequest,
    session: Arc<dyn PlaybackSession>,
}

impl Playbacks {
    /// An empty manager publishing to `events`.
    pub(crate) fn new(events: EventBus) -> Arc<Self> {
        Arc::new(Playbacks {
            events,
            sessions: Mutex::new(BTreeMap::new()),
        })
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
    ) {
        let stream = session.stream();
        self.sessions().insert(
            stream,
            Live {
                project,
                request,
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

    fn sessions(&self) -> MutexGuard<'_, BTreeMap<FrameStreamId, Live>> {
        // Every update is a single insert or remove.
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The observer of one project's playbacks: it publishes to the event bus
/// and keeps the live map current.
struct LiveObserver {
    playbacks: Arc<Playbacks>,
    project: ProjectId,
}

impl PlaybackObserver for LiveObserver {
    fn position(&self, stream: FrameStreamId, pts: Rational) {
        self.playbacks.events.publish(&Event::PlaybackPosition {
            project: self.project,
            stream,
            pts,
        });
    }

    fn stopped(&self, stream: FrameStreamId, reason: PlaybackStopReason, dropped_frames: u64) {
        self.playbacks.finish(stream);
        self.playbacks.events.publish(&Event::PlaybackStopped {
            project: self.project,
            stream,
            reason,
            dropped_frames,
        });
    }
}
