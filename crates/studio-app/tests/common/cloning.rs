//! Voices that are cloned at a Provider, and who hears of it.

use std::time::{Duration, Instant};

use studio_core::api::{Command, EngineEvent, Event, Reply, Request};
use studio_core::{
    CloneGap, CloneRefusal, CloneStanding, CloningOutcome, EncodedFrame, EndpointId, Error,
    FrameOptions, FrameStreamId, ProjectId, RoutingPolicy, RunAcceptance, RunNeed, Usd,
    VoiceBinding, VoiceClone, VoiceId,
};

use super::film::Film;
use super::spoken::agreeing_to;
use super::studio::Studio;

/// A client that notes all it is told.
pub struct Overhearing<'a> {
    pub client: &'a mut dyn Studio,
    pub heard: String,
}

impl Overhearing<'_> {
    fn note(&mut self, heard: &impl std::fmt::Debug, as_sent: Option<String>) {
        self.heard.push_str(&format!("{heard:?}\n"));
        self.heard.push_str(&as_sent.unwrap_or_default());
    }
}

impl Studio for Overhearing<'_> {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let reply = self.client.request(request);
        let as_sent = match &reply {
            Ok(reply) => serde_json::to_string(reply).unwrap(),
            Err(error) => format!("{error}\n"),
        };
        self.note(&reply, Some(as_sent));
        reply
    }

    fn watch(&mut self, project: ProjectId) {
        self.client.watch(project);
    }

    fn next_event(&mut self) -> Event {
        let event = self.client.next_event();
        self.note(&event, serde_json::to_string(&event).ok());
        event
    }

    fn watch_engine(&mut self) {
        self.client.watch_engine();
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        let event = self.client.next_engine_event();
        self.note(&event, serde_json::to_string(&event).ok());
        event
    }

    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions) {
        self.client.subscribe_frames(stream, options);
    }

    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        self.client.next_frame(stream)
    }

    fn unsubscribe_frames(&mut self, stream: FrameStreamId) {
        self.client.unsubscribe_frames(stream);
    }
}

pub fn clone_voice(film: &Film<'_>, voice: VoiceId, acceptance: Option<RunAcceptance>) -> Command {
    Command::CloneVoice {
        project: film.project,
        voice,
        provider: None,
        acceptance,
    }
}

/// What cloning `voice` needs agreed to.
pub fn needs_to_clone(film: &mut Film<'_>, voice: VoiceId) -> Vec<RunNeed> {
    match film.refusal(clone_voice(film, voice, None)) {
        Error::AcceptanceRequired { needs, .. } => needs,
        other => panic!("expected AcceptanceRequired, got {other:?}"),
    }
}

/// Why `voice` can't be cloned.
pub fn cannot_clone(film: &mut Film<'_>, voice: VoiceId) -> CloneRefusal {
    match film.refusal(clone_voice(film, voice, None)) {
        Error::CloneRefused { why } => why,
        other => panic!("expected CloneRefused, got {other:?}"),
    }
}

/// Agrees to whatever cloning `voice` needs, for five cents at most, and starts
/// it. Returns who does it.
pub fn start_cloning(film: &mut Film<'_>, voice: VoiceId) -> EndpointId {
    let command = clone_voice(film, voice, None);
    let acceptance = match film.studio.request(Request::new(command)) {
        Ok(started) => return cloner(&started, voice),
        Err(Error::AcceptanceRequired { needs, .. }) => RunAcceptance {
            max_cost_usd: Some(Usd::from_cents(5)),
            items: needs,
        },
        Err(other) => panic!("expected AcceptanceRequired, got {other:?}"),
    };
    let started = film.send(clone_voice(film, voice, Some(acceptance)));
    cloner(&started, voice)
}

/// Who clones `voice`, as `started` has it.
fn cloner(started: &Reply, voice: VoiceId) -> EndpointId {
    match started {
        Reply::VoiceCloningStarted {
            voice: of,
            endpoint,
            ..
        } if *of == voice => endpoint.clone(),
        other => panic!("expected VoiceCloningStarted, got {other:?}"),
    }
}

/// Waits until a Voice has been cloned, or not.
pub fn cloned(film: &mut Film<'_>) -> CloningOutcome {
    loop {
        if let Event::VoiceCloningFinished { outcome, .. } = film.studio.next_event() {
            return outcome;
        }
    }
}

/// Clones `voice`, agreeing to whatever that needs, and returns the newest
/// clone of the project.
pub fn cloning(film: &mut Film<'_>, voice: VoiceId) -> VoiceClone {
    start_cloning(film, voice);
    assert_eq!(cloned(film), CloningOutcome::Succeeded);
    film.snapshot().project.clones.pop().expect("a clone")
}

/// The Voices' clones, and whether each can be used.
pub fn clones(film: &mut Film<'_>) -> Vec<CloneStanding> {
    let project = film.project;
    match film.send(Command::ListVoices { project }) {
        Reply::Voices { clones, .. } => clones,
        other => panic!("expected Voices, got {other:?}"),
    }
}

/// Waits until nobody has to ask any more which account the key is for, and
/// returns why each clone can't be used.
pub fn gaps(film: &mut Film<'_>) -> Vec<Option<CloneGap>> {
    gaps_but(film, &CloneGap::AccountUnknown)
}

/// Waits until `passing` is no longer why a clone can't be used, and returns
/// what is.
pub fn gaps_but(film: &mut Film<'_>, passing: &CloneGap) -> Vec<Option<CloneGap>> {
    let since = Instant::now();
    loop {
        let gaps = Vec::from_iter(clones(film).into_iter().map(|clone| clone.gap));
        if !gaps.contains(&Some(passing.clone())) {
            return gaps;
        }
        let waited = since.elapsed();
        assert!(waited < Duration::from_secs(60), "{gaps:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn remove(film: &Film<'_>, clone: &VoiceClone, agreed: bool) -> Command {
    Command::RemoveClone {
        project: film.project,
        clone: clone.voice.clone(),
        acceptance: agreed.then(|| agreeing_to(vec![removing(clone)])).flatten(),
    }
}

/// What the user has to agree to before `clone` is removed.
pub fn removing(clone: &VoiceClone) -> RunNeed {
    RunNeed::RemoveClone {
        clone: clone.voice.clone(),
        name: clone.name.clone(),
    }
}

pub fn set_policy(film: &mut Film<'_>, change: impl FnOnce(&mut RoutingPolicy)) {
    let mut policy = film.snapshot().project.routing_policy;
    change(&mut policy);
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy,
    });
}

pub fn bindings(film: &mut Film<'_>, voice: VoiceId) -> Vec<VoiceBinding> {
    let project = film.snapshot().project;
    project.voice(voice).unwrap().bindings.clone()
}
