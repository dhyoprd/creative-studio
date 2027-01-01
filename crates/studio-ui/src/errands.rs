//! What the user has a Provider do apart from Runs: cloning a Voice and
//! deleting a clone. Each is asked for aside, as a Provider may take its time,
//! and only once the engine has every edit made before it.

use studio_core::api::{Command, Reply};
use studio_core::{Error, ProjectId, RunAcceptance, VoiceId};

use crate::client::Ticket;
use crate::confirmation::Waiting;

/// The errands under way.
#[derive(Debug, Default)]
pub(crate) struct Errands {
    /// Those that have yet to be sent, with what the user agreed to.
    queued: Vec<(Waiting, Option<RunAcceptance>)>,
    /// Those the engine has yet to answer.
    sent: Vec<(Ticket, Waiting)>,
}

/// What the engine answered.
#[derive(Debug)]
pub(crate) enum Answered {
    Done(Waiting),
    Refused(Waiting, Error),
}

impl Errands {
    /// Has `waiting` done as far as the user agreed to it, unless it is under
    /// way.
    pub(crate) fn add(&mut self, waiting: Waiting, acceptance: Option<RunAcceptance>) {
        if !self.all().any(|known| *known == waiting) {
            self.queued.push((waiting, acceptance));
        }
    }

    fn all(&self) -> impl Iterator<Item = &Waiting> {
        let queued = self.queued.iter().map(|(waiting, _)| waiting);
        queued.chain(self.sent.iter().map(|(_, waiting)| waiting))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.queued.is_empty() && self.sent.is_empty()
    }

    /// The Voices that are to be cloned.
    pub(crate) fn clonings(&self) -> impl Iterator<Item = VoiceId> {
        self.all().filter_map(|waiting| match waiting {
            Waiting::Clone { voice, .. } => Some(*voice),
            Waiting::Run { .. } | Waiting::RemoveClone(_) => None,
        })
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
        let goes = |errand: &mut (Waiting, Option<RunAcceptance>)| !is_asked || errand.1.is_some();
        for (waiting, acceptance) in self.queued.extract_if(.., goes) {
            let ticket = ask(waiting.command(project, acceptance));
            self.sent.push((ticket, waiting));
        }
    }

    /// Takes in the answer to `ticket`, if that was to one of these.
    pub(crate) fn answered(
        &mut self,
        ticket: Ticket,
        result: &Result<Reply, Error>,
    ) -> Option<Answered> {
        let at = self.sent.iter().position(|(sent, _)| *sent == ticket)?;
        let (_, waiting) = self.sent.remove(at);
        Some(match result {
            Ok(_) => Answered::Done(waiting),
            Err(why) => Answered::Refused(waiting, why.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{ProviderId, ProviderVoice};

    use super::*;

    const PROJECT: ProjectId = ProjectId(1);

    fn clone(voice: u64) -> Waiting {
        Waiting::Clone {
            voice: VoiceId(voice),
            provider: ProviderId("test".to_owned()),
            sent: "mara.wav".to_owned(),
        }
    }

    fn remove() -> Waiting {
        Waiting::RemoveClone(ProviderVoice {
            provider: ProviderId("test".to_owned()),
            set: None,
            voice_id: "a-clone".to_owned(),
        })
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
        let Some(Answered::Refused(waiting, _)) = answered else {
            panic!("expected it to be refused, got {answered:?}");
        };
        assert_eq!(waiting, clone(1));
        assert!(errands.is_empty());
    }

    #[test]
    fn nothing_new_is_asked_while_the_user_has_a_question_to_answer() {
        let mut errands = Errands::default();
        let agreed = Some(RunAcceptance::default());
        errands.add(clone(1), None);
        errands.add(remove(), agreed.clone());

        assert_eq!(
            sent(&mut errands, true),
            [remove().command(PROJECT, agreed)]
        );
        assert_eq!(sent(&mut errands, false), [clone(1).command(PROJECT, None)]);
    }
}
