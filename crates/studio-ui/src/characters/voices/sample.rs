//! The sample of a ready-made voice, played as anything else is (ADR-0002) and
//! so at the user's listening volume: one at a time.

use studio_core::api::{Command, Event, Reply};
use studio_core::{
    Error, FrameStreamId, PlaybackSound, PlaybackSource, ProjectId, ProviderVoice, Rational,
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
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Silent,
    /// The playback was asked for, and the engine has yet to answer.
    Asked {
        voice: ProviderVoice,
        ticket: Ticket,
        /// The playbacks that were over since, as this one may be by the time
        /// that the answer comes.
        over: Vec<FrameStreamId>,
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
        // One at a time: what is asked for is stopped once it plays.
        if self.asked.is_none() || matches!(self.state, State::Asked { .. }) {
            return;
        }
        if let State::Playing { stream, .. } = self.state {
            ask(Command::StopPlayback { project, stream });
        }
        self.state = match self.asked.take().flatten() {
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
                over: Vec::new(),
            },
        };
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(super) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let (voice, over) = match &mut self.state {
            State::Asked {
                voice,
                ticket: own,
                over,
            } if *own == ticket => (voice.clone(), std::mem::take(over)),
            _ => return false,
        };
        self.state = match result {
            Ok(Reply::PlaybackStarted { stream }) if !over.contains(stream) => State::Playing {
                voice,
                stream: *stream,
            },
            Ok(_) => State::Silent,
            Err(error) => {
                let why = match error {
                    Error::PlaybackFailed { reason } => reason.clone(),
                    error => error.to_string(),
                };
                self.failed = Some((voice, excerpt(&why, BRIEF)));
                State::Silent
            }
        };
        true
    }

    pub(super) fn event(&mut self, event: &Event) {
        match (event, &mut self.state) {
            (Event::PlaybackStopped { stream, .. }, State::Asked { over, .. }) => {
                over.push(*stream);
            }
            (Event::PlaybackStopped { stream, .. }, State::Playing { stream: own, .. })
                if stream == own =>
            {
                self.state = State::Silent;
            }
            (
                Event::PlaybackSound {
                    stream,
                    sound: PlaybackSound::Silent { reason },
                    ..
                },
                State::Playing { stream: own, voice },
            ) if stream == own => {
                self.failed = Some((voice.clone(), excerpt(why_silent(reason), BRIEF)));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{PlaybackStopReason, ProviderId};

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
        // Another is wanted before the first one plays.
        sample.toggle(&bram);
        assert!(asked(&mut sample, &mut tickets).is_empty());
        assert_eq!(sample.hearing(&ada), Hearing::No);
        assert_eq!(sample.hearing(&bram), Hearing::Loading);
        assert!(!sample.answered(Ticket(9), &started(8)));
        assert!(sample.answered(Ticket(1), &started(7)));
        assert_eq!(asked(&mut sample, &mut tickets), ["stop 7", "start bram"]);
        assert!(sample.answered(Ticket(3), &started(8)));
        assert_eq!(sample.hearing(&bram), Hearing::Playing);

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
    }
}
