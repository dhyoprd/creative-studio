//! What the user has a Provider do apart from Runs: cloning a Voice and
//! deleting a clone. Each is asked for aside, as a Provider may take its time,
//! and only once the engine has every edit made before it.

use studio_core::api::{Command, Event, Reply};
use studio_core::{Error, ProjectId, ProviderId, ProviderVoice, RunAcceptance, VoiceId};

use crate::client::Ticket;
use crate::confirmation::{Confirmation, Waiting};

/// Something for a Provider to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Errand {
    /// `provider` is to clone `voice`.
    Clone {
        voice: VoiceId,
        provider: ProviderId,
    },
    /// A clone is to be deleted from the user's account.
    RemoveClone(ProviderVoice),
}

impl Errand {
    /// The API command that asks for it in `project`, with what the user
    /// agreed to.
    pub(crate) fn command(&self, project: ProjectId, acceptance: Option<RunAcceptance>) -> Command {
        match self.clone() {
            Errand::Clone { voice, provider } => Command::CloneVoice {
                project,
                voice,
                provider: Some(provider),
                acceptance,
            },
            Errand::RemoveClone(clone) => Command::RemoveClone {
                project,
                clone,
                acceptance,
            },
        }
    }
}

/// The errands under way.
#[derive(Debug, Default)]
pub(crate) struct Errands {
    /// Those that have yet to be sent, with what the user agreed to.
    queued: Vec<(Errand, Option<RunAcceptance>)>,
    /// Those the engine has yet to answer.
    sent: Vec<Sent>,
    /// The Voices that the engine is having cloned, and where, until it says
    /// more of it: their Jobs wait for their turn, and nobody can list them.
    begun: Vec<(VoiceId, ProviderId)>,
}

#[derive(Debug)]
struct Sent {
    ticket: Ticket,
    errand: Errand,
    /// The engine has said more of it already.
    is_heard_of: bool,
}

/// What the engine answered.
#[derive(Debug)]
pub(crate) enum Answered {
    Done(Errand),
    Refused(Errand, Error),
}

/// What becomes of something the engine refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The user is asked for what it needs.
    Asked,
    /// They are, once they have answered another question.
    Later,
    /// They can't help it.
    Final,
}

impl Errands {
    /// Has `errand` done as far as the user agreed to it, unless it is under
    /// way.
    pub(crate) fn add(&mut self, errand: Errand, acceptance: Option<RunAcceptance>) {
        if self.sent.iter().any(|sent| sent.errand == errand) {
            return;
        }
        match self.queued.iter_mut().find(|(known, _)| *known == errand) {
            Some((_, agreed)) => *agreed = acceptance.or(agreed.take()),
            None => self.queued.push((errand, acceptance)),
        }
    }

    /// Whether the engine has answered all of them.
    pub(crate) fn is_empty(&self) -> bool {
        self.queued.is_empty() && self.sent.is_empty()
    }

    /// The Voices that are to be cloned.
    pub(crate) fn clonings(&self) -> impl Iterator<Item = VoiceId> {
        let queued = self.queued.iter().map(|(errand, _)| errand);
        let all = queued.chain(self.sent.iter().map(|sent| &sent.errand));
        all.filter_map(|errand| match errand {
            Errand::Clone { voice, .. } => Some(*voice),
            Errand::RemoveClone(_) => None,
        })
    }

    /// The Voices whose Jobs wait for their turn, and where.
    pub(crate) fn begun(&self) -> &[(VoiceId, ProviderId)] {
        &self.begun
    }

    /// Sends what is queued for `project` through `ask`. While the user
    /// `is_asked` about something, only what they agreed to goes: another
    /// question would take the place of that one.
    pub(crate) fn sync(
        &mut self,
        project: ProjectId,
        is_asked: bool,
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        let goes = |errand: &mut (Errand, Option<RunAcceptance>)| !is_asked || errand.1.is_some();
        for (errand, acceptance) in self.queued.extract_if(.., goes) {
            self.sent.push(Sent {
                ticket: ask(errand.command(project, acceptance)),
                errand,
                is_heard_of: false,
            });
        }
    }

    /// Takes in an event of the open project.
    pub(crate) fn event(&mut self, event: &Event) {
        let heard_of = match event {
            Event::VoiceCloningFinished { voice, .. } => Some(*voice),
            Event::JobUpdated { job, .. } if job.state.is_going() => {
                job.cloning.as_ref().map(|cloning| cloning.voice)
            }
            _ => None,
        };
        let Some(heard_of) = heard_of else { return };
        self.begun.retain(|(voice, _)| *voice != heard_of);
        for sent in &mut self.sent {
            sent.is_heard_of |=
                matches!(sent.errand, Errand::Clone { voice, .. } if voice == heard_of);
        }
    }

    /// Takes in the answer to `ticket`, if that was to one of these.
    pub(crate) fn answered(
        &mut self,
        ticket: Ticket,
        result: &Result<Reply, Error>,
    ) -> Option<Answered> {
        let at = self.sent.iter().position(|sent| sent.ticket == ticket)?;
        let sent = self.sent.remove(at);
        if let Err(why) = result {
            return Some(Answered::Refused(sent.errand, why.clone()));
        }
        if let Errand::Clone { voice, provider } = &sent.errand
            && !sent.is_heard_of
        {
            self.begun.push((*voice, provider.clone()));
        }
        Some(Answered::Done(sent.errand))
    }

    /// The engine refused what is `waiting`, for `error`. If the user can
    /// agree to what it needs they are `asked` that, one thing at a time: an
    /// errand comes back after any other question, and makes way for a Run.
    pub(crate) fn refused(
        &mut self,
        asked: &mut Option<Confirmation>,
        waiting: Waiting,
        error: &Error,
    ) -> Refusal {
        let Error::AcceptanceRequired { new_cost, needs } = error else {
            asked.take_if(|asked| asked.waiting == waiting);
            return Refusal::Final;
        };
        let (new_cost, needs) = (*new_cost, needs.clone());
        *asked = Some(match (asked.take(), waiting) {
            (Some(mut same), waiting) if same.waiting == waiting => {
                same.refused_again(new_cost, needs);
                same
            }
            (Some(other), Waiting::Errand(errand)) => {
                self.add(errand, None);
                *asked = Some(other);
                return Refusal::Later;
            }
            (other, run) => {
                if let Some(Waiting::Errand(errand)) = other.map(|other| other.waiting) {
                    self.add(errand, None);
                }
                Confirmation::new(run, new_cost, needs)
            }
        });
        Refusal::Asked
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{CloningOutcome, EndpointId, Estimate, Owner, RunNeed, ShotId};

    use super::*;

    const PROJECT: ProjectId = ProjectId(1);

    fn clone(voice: u64) -> Errand {
        Errand::Clone {
            voice: VoiceId(voice),
            provider: ProviderId("test".to_owned()),
        }
    }

    fn remove() -> Errand {
        Errand::RemoveClone(ProviderVoice {
            provider: ProviderId("test".to_owned()),
            set: None,
            voice_id: "a-clone".to_owned(),
        })
    }

    fn run() -> Waiting {
        Waiting::Run {
            owner: Owner::Shot(ShotId(1)),
            targets: None,
        }
    }

    /// What is sent, by ticket.
    fn sent(errands: &mut Errands, is_asked: bool) -> Vec<Command> {
        let mut sent = Vec::new();
        errands.sync(PROJECT, is_asked, &mut |command| {
            sent.push(command);
            Ticket(sent.len() as u64)
        });
        sent
    }

    fn started() -> Result<Reply, Error> {
        Ok(Reply::VoiceCloningStarted {
            voice: VoiceId(1),
            endpoint: EndpointId("test/voice-clone".to_owned()),
            warnings: Vec::new(),
        })
    }

    fn needs_agreement() -> Error {
        let endpoint = EndpointId("test/voice-clone".to_owned());
        Error::AcceptanceRequired {
            new_cost: Estimate::default(),
            needs: vec![RunNeed::MediaConsent {
                endpoint,
                terms: None,
            }],
        }
    }

    #[test]
    fn an_errand_is_on_its_way_once_however_often_it_is_asked_for() {
        let mut errands = Errands::default();
        errands.add(clone(1), None);
        errands.add(clone(1), None);
        assert_eq!(errands.clonings().collect::<Vec<_>>(), [VoiceId(1)]);

        assert_eq!(sent(&mut errands, false), [clone(1).command(PROJECT, None)]);
        errands.add(clone(1), None);
        assert_eq!(sent(&mut errands, false), []);
        assert_eq!(errands.clonings().collect::<Vec<_>>(), [VoiceId(1)]);

        let project = PROJECT;
        let refused = Err(Error::ProjectNotOpen { project });
        assert!(errands.answered(Ticket(7), &refused).is_none());
        let answered = errands.answered(Ticket(1), &refused);
        let Some(Answered::Refused(errand, _)) = answered else {
            panic!("expected it to be refused, got {answered:?}");
        };
        assert_eq!(errand, clone(1));
        assert!(errands.is_empty() && errands.begun().is_empty());
    }

    #[test]
    fn nothing_new_is_asked_while_the_user_has_a_question_to_answer() {
        let mut errands = Errands::default();
        let agreed = Some(RunAcceptance::default());
        errands.add(clone(1), None);
        errands.add(remove(), None);
        errands.add(remove(), agreed.clone());

        assert_eq!(
            sent(&mut errands, true),
            [remove().command(PROJECT, agreed)]
        );
        assert_eq!(sent(&mut errands, false), [clone(1).command(PROJECT, None)]);
    }

    #[test]
    fn a_cloning_waits_for_its_turn_until_more_is_heard_of_it() {
        let over = |voice| Event::VoiceCloningFinished {
            project: PROJECT,
            voice: VoiceId(voice),
            outcome: CloningOutcome::Cancelled,
        };
        let mut errands = Errands::default();
        errands.add(clone(1), None);
        sent(&mut errands, false);
        errands.event(&over(2));
        errands.answered(Ticket(1), &started());
        assert!(errands.is_empty());
        assert_eq!(errands.begun().len(), 1);
        errands.event(&over(1));
        assert_eq!(errands.begun(), []);

        // The event can come before the answer.
        errands.add(clone(1), None);
        sent(&mut errands, false);
        errands.event(&over(1));
        errands.answered(Ticket(1), &started());
        assert_eq!(errands.begun(), []);
    }

    #[test]
    fn one_question_is_asked_at_a_time_and_none_is_lost() {
        let (mut errands, mut asked) = (Errands::default(), None);
        let is_about =
            |asked: &Option<Confirmation>| asked.as_ref().map(|asked| asked.waiting.clone());
        let clone = || Waiting::Errand(clone(1));
        let needs = needs_agreement();
        let refusal = errands.refused(&mut asked, clone(), &needs);
        assert_eq!(refusal, Refusal::Asked);
        assert!(errands.is_empty());

        // A Run goes first, and the errand is asked about again.
        assert_eq!(errands.refused(&mut asked, run(), &needs), Refusal::Asked);
        assert_eq!(is_about(&asked), Some(run()));
        assert_eq!(sent(&mut errands, true), []);
        assert_eq!(sent(&mut errands, false).len(), 1);
        let Some(Answered::Refused(..)) = errands.answered(Ticket(1), &Err(needs.clone())) else {
            panic!("expected it to be refused");
        };
        let refusal = errands.refused(&mut asked, clone(), &needs);
        assert_eq!(refusal, Refusal::Later);
        assert_eq!(is_about(&asked), Some(run()));
        assert!(!errands.is_empty());

        // What can't be helped is over, and is no reason to drop a question
        // about something else.
        let mut errands = Errands::default();
        let broken = Error::ProjectNotOpen { project: PROJECT };
        let refusal = errands.refused(&mut asked, clone(), &broken);
        assert_eq!(refusal, Refusal::Final);
        assert!(errands.is_empty(), "nobody agreed to another try");
        assert_eq!(is_about(&asked), Some(run()));
        errands.refused(&mut asked, run(), &broken);
        assert_eq!(is_about(&asked), None);
    }
}
