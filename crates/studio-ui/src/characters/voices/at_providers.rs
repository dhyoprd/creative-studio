//! What the Providers have for the project's Voices, as the engine tells it:
//! the ready-made voices and their samples, which clones can be used, and how
//! cloning goes. None of it is project data, and it is asked for aside.

use std::collections::BTreeMap;

use studio_core::api::{Command, EngineEvent, Event, Reply};
use studio_core::{
    CloneGap, CloningOutcome, Error, Project, ProjectId, ProviderVoice, Reach, VoiceClone, VoiceId,
    VoiceMade,
};

use super::ready_made::Directories;
use super::sample::Sample;
use crate::client::Ticket;
use crate::outside::{FULL, excerpt};

#[derive(Debug, Default)]
pub(crate) struct AtProviders {
    pub(super) directories: Directories,
    pub(super) sample: Sample,
    pub(super) standings: Standings,
    /// Why cloning a Voice failed, until it is tried again.
    failed: BTreeMap<VoiceId, String>,
}

impl AtProviders {
    /// Why cloning `voice` failed the last time, if it did.
    pub(super) fn failure(&self, voice: VoiceId) -> Option<&str> {
        self.failed.get(&voice).map(|why| &**why)
    }

    /// `voice` is to be cloned, again or for the first time.
    pub(crate) fn cloning(&mut self, voice: VoiceId) {
        self.failed.remove(&voice);
    }

    /// Takes in an event of the open project.
    pub(crate) fn event(&mut self, event: &Event) {
        self.sample.event(event);
        if let Event::VoiceCloningFinished { voice, outcome, .. } = event {
            match outcome {
                CloningOutcome::Failed { reason, .. } => {
                    self.failed.insert(*voice, excerpt(reason, FULL));
                }
                CloningOutcome::Succeeded | CloningOutcome::Cancelled => {
                    self.failed.remove(voice);
                }
            }
        }
    }

    /// Takes in what the engine says of itself: another Provider Key may be for
    /// another account.
    pub(crate) fn engine_event(&mut self, event: &EngineEvent) {
        if let EngineEvent::ProviderUpdated { status } = event {
            self.directories.changed(&status.provider);
            self.standings.is_stale = true;
        }
    }

    /// Asks the engine, through `ask`, for what the panel lacks.
    pub(crate) fn sync(
        &mut self,
        id: ProjectId,
        project: &Project,
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        self.sample.sync(id, ask);
        // So that the voices in use are called by their names. Unasked only
        // where the project may ask a Provider for anything.
        if project.routing_policy.reach == Reach::Any {
            let bindings = project.voices.iter().flat_map(|voice| &voice.bindings);
            for binding in bindings.filter(|b| b.made == VoiceMade::ReadyMade) {
                self.directories.want(&binding.voice.provider);
            }
        }
        self.directories.sync(ask);
        self.standings.sync(id, &project.clones, ask);
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        self.sample.answered(ticket, result)
            || self.directories.answered(ticket, result)
            || self.standings.answered(ticket, result)
    }
}

/// Which of the project's clones can be used, as the engine last said.
#[derive(Debug, Default)]
pub(super) struct Standings {
    /// Why each clone can't be used, if it can't.
    gaps: Vec<(ProviderVoice, Option<CloneGap>)>,
    /// The clones as they were when that was asked.
    of: Vec<VoiceClone>,
    asked: Option<Ticket>,
    /// Something has changed since, or may have.
    is_stale: bool,
    /// When somebody looked at them who was told what is known now.
    told_at: Option<f64>,
}

/// For how many seconds what the engine said of the clones holds. Only their
/// Providers hear of it when one is verified or deleted there, and the engine
/// doesn't ask them for ever by itself.
const HOLDS_FOR: f64 = 60.0;

impl Standings {
    /// Why `clone` can't be used, if it can't. `None` if the engine has yet to
    /// say.
    pub(super) fn gap(&self, clone: &ProviderVoice) -> Option<Option<&CloneGap>> {
        let told = self.gaps.iter().find(|(of, _)| of == clone);
        told.map(|(_, gap)| gap.as_ref())
    }

    /// The [`gap`](Self::gap) of `clone`, for somebody who looks at it.
    pub(super) fn of(
        &mut self,
        ctx: &egui::Context,
        clone: &ProviderVoice,
    ) -> Option<Option<&CloneGap>> {
        self.looked_at(ctx);
        self.gap(clone)
    }

    /// Somebody looks at them, so they are to be as they are by now.
    fn looked_at(&mut self, ctx: &egui::Context) {
        if self.asked.is_some() {
            return;
        }
        let now = ctx.input(|input| input.time);
        let left = HOLDS_FOR - (now - *self.told_at.get_or_insert(now));
        if left <= 0.0 {
            self.is_stale = true;
        } else {
            ctx.request_repaint_after_secs(left as f32);
        }
    }

    fn sync(
        &mut self,
        project: ProjectId,
        clones: &[VoiceClone],
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        if self.asked.is_some() || !(self.is_stale || self.of != clones) {
            return;
        }
        self.is_stale = false;
        self.of = clones.to_vec();
        match clones.is_empty() {
            true => self.gaps.clear(),
            false => self.asked = Some(ask(Command::ListVoices { project })),
        }
    }

    fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        if self.asked != Some(ticket) {
            return false;
        }
        self.asked = None;
        self.told_at = None;
        // Otherwise it is asked again before long.
        if let Ok(Reply::Voices { clones, .. }) = result {
            let gaps = clones
                .iter()
                .map(|c| (c.clone.voice.clone(), c.gap.clone()));
            self.gaps = gaps.collect();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{AccountHash, CloneStanding, ProviderId};

    use super::*;

    const PROJECT: ProjectId = ProjectId(1);

    fn clone(id: &str) -> VoiceClone {
        let provider = ProviderId("test".to_owned());
        VoiceClone {
            account: AccountHash::of(&provider, "ada"),
            voice: ProviderVoice {
                provider,
                set: None,
                voice_id: id.to_owned(),
            },
            name: "Mara".to_owned(),
            verified: true,
            cloned_from: VoiceId(1),
        }
    }

    fn told(clones: &[VoiceClone], gap: Option<CloneGap>) -> Result<Reply, Error> {
        let of = |clone: &VoiceClone| CloneStanding {
            clone: clone.clone(),
            gap: gap.clone(),
        };
        Ok(Reply::Voices {
            voices: Vec::new(),
            clones: clones.iter().map(of).collect(),
        })
    }

    #[test]
    fn the_engine_is_asked_again_once_something_has_changed() {
        let (mut standings, mut tickets) = (Standings::default(), 0);
        let mut asks = |standings: &mut Standings, clones: &[VoiceClone]| {
            let before = tickets;
            standings.sync(PROJECT, clones, &mut |command| {
                assert_eq!(command, Command::ListVoices { project: PROJECT });
                tickets += 1;
                Ticket(tickets)
            });
            tickets > before
        };
        let clones = [clone("1")];
        assert!(!asks(&mut standings, &[]), "there is nothing to ask about");
        assert!(asks(&mut standings, &clones));
        assert_eq!(standings.gap(&clones[0].voice), None);

        // Another key is set while the engine has yet to answer.
        standings.is_stale = true;
        assert!(!asks(&mut standings, &clones));
        assert!(!standings.answered(Ticket(9), &told(&clones, None)));
        assert!(standings.answered(Ticket(1), &told(&clones, None)));
        assert_eq!(standings.gap(&clones[0].voice), Some(None));
        assert!(asks(&mut standings, &clones));
        let other = Some(CloneGap::OtherAccount);
        assert!(standings.answered(Ticket(2), &told(&clones, other.clone())));
        assert_eq!(standings.gap(&clones[0].voice), Some(other.as_ref()));
        assert!(!asks(&mut standings, &clones));

        // Nobody says so when a clone is verified at its Provider.
        let ctx = egui::Context::default();
        let mut asks_at = |time| {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut drawn = ctx.run_ui(input, |ui| standings.looked_at(ui.ctx()));
            drawn.textures_delta.clear();
            asks(&mut standings, &clones)
        };
        assert!(!asks_at(1.0));
        assert!(!asks_at(60.0));
        assert!(asks_at(61.5));
    }
}
