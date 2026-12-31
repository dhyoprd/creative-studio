//! The picture of one reference, played through the API as any other Asset is
//! (ADR-0002): a playback that stays paused at its only Frame. It runs while
//! the panel shows the reference and no longer.

use studio_core::api::{Command, Reply};
use studio_core::{AssetId, Error, FrameStreamId, PlaybackSource, ProjectId, Rational};

use crate::client::Ticket;

/// The picture that the panel shows, or is waiting for.
#[derive(Debug, Default)]
pub(crate) struct Picture {
    /// What the panel wants to show, said anew each frame it is drawn.
    wanted: Option<AssetId>,
    state: State,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Nothing,
    /// The playback was asked for, and the engine has yet to answer.
    Asked {
        asset: AssetId,
        ticket: Ticket,
    },
    Playing {
        asset: AssetId,
        stream: FrameStreamId,
        /// Its Frame has been there to show. If it no longer is, other
        /// streams took its place.
        shown: bool,
    },
    Failed {
        asset: AssetId,
        why: String,
    },
}

impl Picture {
    /// Asks for `asset` in this frame.
    pub(super) fn want(&mut self, asset: AssetId) {
        self.wanted = Some(asset);
    }

    /// The stream that `asset` is on, once there is one.
    pub(super) fn stream(&self, asset: AssetId) -> Option<FrameStreamId> {
        match self.state {
            State::Playing {
                asset: of, stream, ..
            } if of == asset => Some(stream),
            _ => None,
        }
    }

    /// The stream it holds, whichever Asset is on it.
    pub(crate) fn held(&self) -> Option<FrameStreamId> {
        match self.state {
            State::Playing { stream, .. } => Some(stream),
            _ => None,
        }
    }

    /// Why `asset` can't be shown, if it can't.
    pub(super) fn failure(&self, asset: AssetId) -> Option<&str> {
        match &self.state {
            State::Failed { asset: of, why } if *of == asset => Some(why),
            _ => None,
        }
    }

    /// Asks the engine, through `ask`, for what was wanted since it was last
    /// called, and stops what no longer is. `is_showing` says whether there
    /// is still a Frame of a stream.
    pub(crate) fn sync(
        &mut self,
        project: ProjectId,
        is_showing: impl Fn(FrameStreamId) -> bool,
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        let wanted = self.wanted.take();
        match &mut self.state {
            // One at a time: what is asked for is stopped once it plays.
            State::Asked { .. } => return,
            State::Playing {
                asset,
                stream,
                shown,
            } => {
                let is_there = is_showing(*stream);
                let is_lost = *shown && !is_there;
                *shown |= is_there;
                if wanted == Some(*asset) && !is_lost {
                    return;
                }
                let stream = *stream;
                ask(Command::StopPlayback { project, stream });
            }
            State::Failed { asset, .. } if wanted == Some(*asset) => return,
            State::Failed { .. } | State::Nothing => {}
        }
        self.state = match wanted {
            None => State::Nothing,
            Some(asset) => State::Asked {
                asset,
                ticket: ask(Command::StartPlayback {
                    project,
                    source: PlaybackSource::Asset { asset },
                    start: Rational::ZERO,
                    range: None,
                    looping: false,
                    paused: true,
                }),
            },
        };
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let State::Asked { asset, ticket: own } = self.state else {
            return false;
        };
        if own != ticket {
            return false;
        }
        self.state = match result {
            Ok(Reply::PlaybackStarted { stream }) => State::Playing {
                asset,
                stream: *stream,
                shown: false,
            },
            Ok(_) => State::Nothing,
            Err(error) => State::Failed {
                asset,
                why: error.to_string(),
            },
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: ProjectId = ProjectId(1);

    /// What `picture` asks for, by name and in order. Each has the next ticket.
    fn asked(picture: &mut Picture, showing: bool, tickets: &mut u64) -> Vec<String> {
        let mut asked = Vec::new();
        picture.sync(PROJECT, |_| showing, &mut |command| {
            asked.push(match command {
                Command::StartPlayback {
                    source: PlaybackSource::Asset { asset },
                    paused: true,
                    ..
                } => format!("start {asset}"),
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

    #[test]
    fn a_picture_plays_while_it_is_wanted_and_makes_way_for_the_next() {
        let (mut picture, mut tickets) = (Picture::default(), 0);
        let (one, two) = (AssetId(1), AssetId(2));
        assert!(asked(&mut picture, false, &mut tickets).is_empty());

        picture.want(one);
        assert_eq!(asked(&mut picture, false, &mut tickets), ["start 1"]);
        // Another is wanted before the first one plays.
        picture.want(two);
        assert!(asked(&mut picture, false, &mut tickets).is_empty());
        assert!(!picture.answered(Ticket(9), &started(8)));
        assert!(picture.answered(Ticket(1), &started(7)));
        picture.want(two);
        assert_eq!(
            asked(&mut picture, false, &mut tickets),
            ["stop 7", "start 2"]
        );
        assert_eq!(picture.stream(one), None);

        assert!(picture.answered(Ticket(3), &started(8)));
        picture.want(two);
        assert!(asked(&mut picture, true, &mut tickets).is_empty());
        assert_eq!(picture.stream(two), Some(FrameStreamId(8)));
        // Its textures went to other streams.
        picture.want(two);
        assert_eq!(
            asked(&mut picture, false, &mut tickets),
            ["stop 8", "start 2"]
        );

        // The panel is hidden.
        assert!(picture.answered(Ticket(5), &started(9)));
        assert_eq!(asked(&mut picture, true, &mut tickets), ["stop 9"]);
        assert_eq!(picture.held(), None);
    }

    #[test]
    fn a_picture_that_failed_is_not_asked_for_over_and_over() {
        let (mut picture, mut tickets) = (Picture::default(), 0);
        let one = AssetId(1);
        picture.want(one);
        asked(&mut picture, false, &mut tickets);
        let refused = Err(Error::AssetNotFound { asset: one });
        assert!(picture.answered(Ticket(1), &refused));
        picture.want(one);
        assert!(asked(&mut picture, false, &mut tickets).is_empty());
        assert!(picture.failure(one).is_some());
    }
}
