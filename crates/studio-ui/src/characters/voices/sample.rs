//! The sample of a ready-made voice, played as anything else is (ADR-0002) and
//! so at the user's listening volume: one at a time.

use studio_core::api::{Command, Event, Reply};
use studio_core::{
    Error, FrameStreamId, PlaybackSound, PlaybackSource, PlaybackStopReason, ProjectId,
    ProviderVoice, Rational,
};

use crate::client::Ticket;
use crate::outside::{BRIEF, excerpt};
use crate::words::why_silent;

/// What the user hears, or is waiting for.
#[derive(Debug, Default)]
pub(super) struct Sample {
    state: State,
    /// What the user asked for since that was last seen to: a voice, or silence.
    asked: Option<Option<ProviderVoice>>,
    /// Which voice couldn't be heard last, and why.
    failed: Option<(ProviderVoice, String)>,
    /// Playbacks that the user went on from before the engine had answered.
    left: Vec<Ticket>,
    /// Those of them that play since.
    unwanted: Vec<FrameStreamId>,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Silent,
    /// The playback was asked for, and the engine has yet to answer.
    Asked {
        voice: ProviderVoice,
        ticket: Ticket,
        /// What was said of playbacks since. Of this one, too, that can come
        /// before the answer does.
        early: Vec<Event>,
    },
    Playing {
        voice: ProviderVoice,
        stream: FrameStreamId,
    },
}

/// How the sample of one voice is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hearing {
    No,
    Loading,
    Playing,
}

impl Sample {
    /// The user wants to hear `voice`, or no longer if it is what they hear.
    pub(super) fn toggle(&mut self, voice: &ProviderVoice) {
        let is_heard = self.hearing(voice) != Hearing::No;
        self.asked = Some((!is_heard).then(|| voice.clone()));
        self.failed = None;
    }

    pub(super) fn stop(&mut self) {
        self.asked = Some(None);
    }

    pub(super) fn hearing(&self, voice: &ProviderVoice) -> Hearing {
        if let Some(asked) = &self.asked {
            return match asked.as_ref() == Some(voice) {
                true => Hearing::Loading,
                false => Hearing::No,
            };
        }
        match &self.state {
            State::Asked { voice: of, .. } if of == voice => Hearing::Loading,
            State::Playing { voice: of, .. } if of == voice => Hearing::Playing,
            _ => Hearing::No,
        }
    }

    /// Why `voice` couldn't be heard, if it was the last one asked for.
    pub(super) fn failure(&self, voice: &ProviderVoice) -> Option<&str> {
        let failed = self.failed.as_ref().filter(|(of, _)| of == voice);
        failed.map(|(_, why)| &**why)
    }

    /// Asks the engine, through `ask`, for what the user asked for.
    pub(super) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        if let Some(stream) = self.playing().filter(|_| self.asked.is_some()) {
            self.unwanted.push(stream);
        }
        for stream in self.unwanted.drain(..) {
            ask(Command::StopPlayback { project, stream });
        }
        let Some(asked) = self.asked.take() else {
            return;
        };
        if let State::Asked { ticket, .. } = self.state {
            self.left.push(ticket);
        }
        self.state = match asked {
            None => State::Silent,
            Some(voice) => State::Asked {
                ticket: ask(Command::StartPlayback {
                    project,
                    source: PlaybackSource::VoiceSample {
                        voice: voice.clone(),
                    },
                    start: Rational::ZERO,
                    range: None,
                    looping: false,
                    paused: false,
                }),
                voice,
                early: Vec::new(),
            },
        };
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(super) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        if let Some(at) = self.left.iter().position(|left| *left == ticket) {
            self.left.remove(at);
            if let Ok(Reply::PlaybackStarted { stream }) = result {
                self.unwanted.push(*stream);
            }
            return true;
        }
        let (voice, early) = match &mut self.state {
            State::Asked {
                voice,
                ticket: own,
                early,
            } if *own == ticket => (voice.clone(), std::mem::take(early)),
            _ => return false,
        };
        self.state = State::Silent;
        match result {
            Ok(Reply::PlaybackStarted { stream }) => {
                let stream = *stream;
                self.state = State::Playing { voice, stream };
                for event in &early {
                    self.event(event);
                }
            }
            Ok(_) => {}
            Err(Error::PlaybackFailed { reason }) => self.failed(voice, reason),
            Err(error) => self.failed(voice, &error.to_string()),
        }
        true
    }

    fn failed(&mut self, voice: ProviderVoice, why: &str) {
        self.failed = Some((voice, excerpt(why, BRIEF)));
    }

    fn playing(&self) -> Option<FrameStreamId> {
        match self.state {
            State::Playing { stream, .. } => Some(stream),
            _ => None,
        }
    }

    pub(super) fn event(&mut self, event: &Event) {
        let (Event::PlaybackStopped { stream, .. } | Event::PlaybackSound { stream, .. }) = event
        else {
            return;
        };
        let voice = match &mut self.state {
            State::Asked { early, .. } => return early.push(event.clone()),
            State::Playing { stream: own, voice } if stream == own => voice.clone(),
            _ => return,
        };
        match event {
            Event::PlaybackStopped { reason, .. } => {
                self.state = State::Silent;
                if let PlaybackStopReason::Failed { reason } = reason {
                    self.failed(voice, reason);
                }
            }
            Event::PlaybackSound {
                sound: PlaybackSound::Silent { reason },
                ..
            } => self.failed(voice, why_silent(reason)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{ProviderId, SilentReason};

    use super::*;

    const PROJECT: ProjectId = ProjectId(1);

    fn voice(id: &str) -> ProviderVoice {
        ProviderVoice {
            provider: ProviderId("test".to_owned()),
            set: None,
            voice_id: id.to_owned(),
        }
    }

    /// What `sample` asks for, by name and in order. Each has the next ticket.
    fn asked(sample: &mut Sample, tickets: &mut u64) -> Vec<String> {
        let mut asked = Vec::new();
        sample.sync(PROJECT, &mut |command| {
            asked.push(match command {
                Command::StartPlayback {
                    source: PlaybackSource::VoiceSample { voice },
                    paused: false,
                    ..
                } => format!("start {}", voice.voice_id),
                Command::StopPlayback { stream, .. } => format!("stop {}", stream.0),
                other => panic!("unexpected {other:?}"),
            });
            *tickets += 1;
            Ticket(*tickets)
        });
        asked
    }

    fn started(stream: u64) -> Result<Reply, Error> {
        let stream = FrameStreamId(stream);
        Ok(Reply::PlaybackStarted { stream })
    }

    fn over(stream: u64) -> Event {
        Event::PlaybackStopped {
            project: PROJECT,
            stream: FrameStreamId(stream),
            reason: PlaybackStopReason::Ended,
            dropped_frames: 0,
        }
    }

    #[test]
    fn one_sample_stops_when_another_starts() {
        let (mut sample, mut tickets) = (Sample::default(), 0);
        let (ada, bram) = (voice("ada"), voice("bram"));
        assert!(asked(&mut sample, &mut tickets).is_empty());

        sample.toggle(&ada);
        assert_eq!(asked(&mut sample, &mut tickets), ["start ada"]);
        // Another is wanted before the first one plays, and doesn't wait for
        // it.
        sample.toggle(&bram);
        assert_eq!(asked(&mut sample, &mut tickets), ["start bram"]);
        assert_eq!(sample.hearing(&ada), Hearing::No);
        assert_eq!(sample.hearing(&bram), Hearing::Loading);
        assert!(!sample.answered(Ticket(9), &started(8)));
        assert!(sample.answered(Ticket(1), &started(7)));
        assert_eq!(asked(&mut sample, &mut tickets), ["stop 7"]);
        assert!(sample.answered(Ticket(2), &started(8)));
        assert_eq!(sample.hearing(&bram), Hearing::Playing);
        sample.toggle(&ada);
        assert_eq!(asked(&mut sample, &mut tickets), ["stop 8", "start ada"]);
        sample.toggle(&bram);
        assert!(sample.answered(Ticket(5), &started(7)));
        assert_eq!(asked(&mut sample, &mut tickets), ["stop 7", "start bram"]);
        assert!(sample.answered(Ticket(7), &started(8)));

        // The same button stops it.
        sample.toggle(&bram);
        assert_eq!(asked(&mut sample, &mut tickets), ["stop 8"]);
        assert_eq!(sample.hearing(&bram), Hearing::No);
    }

    #[test]
    fn a_sample_that_is_over_can_be_heard_again() {
        let (mut sample, mut tickets) = (Sample::default(), 0);
        let ada = voice("ada");
        sample.toggle(&ada);
        asked(&mut sample, &mut tickets);
        sample.answered(Ticket(1), &started(7));
        sample.event(&over(6));
        assert_eq!(sample.hearing(&ada), Hearing::Playing);
        sample.event(&over(7));
        assert_eq!(sample.hearing(&ada), Hearing::No);

        // It can be over before the answer comes.
        sample.toggle(&ada);
        assert_eq!(asked(&mut sample, &mut tickets), ["start ada"]);
        sample.event(&over(8));
        assert!(sample.answered(Ticket(2), &started(8)));
        assert_eq!(sample.hearing(&ada), Hearing::No);
    }

    #[test]
    fn why_it_could_not_be_heard_is_said_until_something_is_heard_again() {
        let (mut sample, mut tickets) = (Sample::default(), 0);
        let (ada, bram) = (voice("ada"), voice("bram"));
        sample.toggle(&ada);
        asked(&mut sample, &mut tickets);
        let reason = "there is no network".to_owned();
        let refused = Err(Error::PlaybackFailed { reason });
        assert!(sample.answered(Ticket(1), &refused));
        assert_eq!(sample.failure(&ada), Some("there is no network"));
        assert_eq!(sample.failure(&bram), None);
        sample.toggle(&bram);
        assert_eq!(sample.failure(&ada), None);

        // The engine may say so before it names the playback.
        asked(&mut sample, &mut tickets);
        sample.event(&Event::PlaybackSound {
            project: PROJECT,
            stream: FrameStreamId(7),
            sound: PlaybackSound::Silent {
                reason: SilentReason::Headless,
            },
        });
        assert!(sample.answered(Ticket(2), &started(7)));
        assert!(sample.failure(&bram).is_some());
        let reason = "the disk is gone".to_owned();
        sample.event(&Event::PlaybackStopped {
            project: PROJECT,
            stream: FrameStreamId(7),
            reason: PlaybackStopReason::Failed { reason },
            dropped_frames: 0,
        });
        assert_eq!(sample.failure(&bram), Some("the disk is gone"));
        assert_eq!(sample.hearing(&bram), Hearing::No);
    }
}
