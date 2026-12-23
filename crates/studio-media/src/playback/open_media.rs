//! The media a playback session has open. Opening a video indexes it and
//! decodes from a keyframe, which can take longer than a frame shows, so what
//! comes up next is opened ahead of time on threads of its own. What has been
//! played is let go of.

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread::JoinHandle;

use studio_core::{
    BlobHash, Frame, FrameRequest, FrameStream, MediaError, MediaReader, PixelFormat, PlaybackClip,
    Rational,
};

/// How many streams stay open once used: the one showing, and the last two
/// besides, so that scrubbing back and forth over a cut opens nothing.
const KEPT: usize = 3;
/// How many cuts ahead are made ready.
pub(super) const AHEAD: usize = 3;
/// The most streams opened ahead at once, those no longer wanted included.
const OPENING: usize = 2 * AHEAD;

/// An open stream of some media.
struct Open {
    blob: BlobHash,
    stream: Box<dyn FrameStream>,
    /// Whether it reads the media's Proxy.
    proxy: bool,
    /// The time in the media it last gave the Frame of.
    at: Rational,
}

impl Open {
    fn new(
        reader: &dyn MediaReader,
        clip: &PlaybackClip,
        at: Rational,
        target: (u32, u32),
    ) -> Result<Open, MediaError> {
        let request = FrameRequest::new(PixelFormat::Nv12);
        let opened = reader.open_for_playback(&clip.file, &clip.blob, request, target)?;
        Ok(Open {
            blob: clip.blob,
            stream: opened.stream,
            proxy: opened.proxy,
            at,
        })
    }
}

/// Where playback goes on to other media, or to another time in the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cut {
    /// The Clip that shows from here.
    pub(super) clip: PlaybackClip,
    /// The time in its media that it shows first.
    pub(super) at: Rational,
}

/// A stream being opened for a cut, and decoded to its first Frame, on a
/// thread.
struct Ahead {
    cut: Cut,
    opening: Opening,
}

/// Gives `None` if the media can't be opened. Whoever needs it then opens it
/// again, and reports why it can't.
type Opening = JoinHandle<Option<Open>>;

pub(super) struct OpenMedia {
    reader: Arc<dyn MediaReader>,
    /// The streams used, the latest first.
    kept: VecDeque<Open>,
    ahead: Vec<Ahead>,
    /// What was opening for cuts that are no longer coming.
    unwanted: Vec<Opening>,
}

impl OpenMedia {
    pub(super) fn new(reader: Arc<dyn MediaReader>) -> OpenMedia {
        OpenMedia {
            reader,
            kept: VecDeque::new(),
            ahead: Vec::new(),
            unwanted: Vec::new(),
        }
    }

    /// The Frame of `clip`'s media at `at`, a time in that media, for playback
    /// at `target`'s size. It comes from the media's Proxy once that is ready.
    pub(super) fn frame(
        &mut self,
        clip: &PlaybackClip,
        at: Rational,
        target: (u32, u32),
    ) -> Result<Option<Frame>, MediaError> {
        let mut open = match self.take(clip, at) {
            Some(open) => open,
            None => Open::new(&*self.reader, clip, at, target)?,
        };
        if !open.proxy && self.reader.proxy_ready(&clip.blob) {
            let reopened = Open::new(&*self.reader, clip, at, target)?;
            if reopened.proxy {
                open = reopened;
            }
        }
        open.at = at;
        let frame = open.stream.frame_at(at);
        self.kept.push_front(open);
        self.kept.truncate(KEPT);
        frame
    }

    /// Makes the first Frame of each of `cuts` ready, and forgets any made
    /// ready for a cut that is not among them.
    pub(super) fn look_ahead(&mut self, cuts: Vec<Cut>, target: (u32, u32)) {
        let (wanted, unwanted): (Vec<_>, Vec<_>) =
            (self.ahead.drain(..)).partition(|ahead: &Ahead| cuts.contains(&ahead.cut));
        self.ahead = wanted;
        self.unwanted
            .extend(unwanted.into_iter().map(|ahead| ahead.opening));
        self.unwanted.retain(|opening| !opening.is_finished());
        for cut in cuts {
            if self.ahead.iter().any(|ahead| ahead.cut == cut) {
                continue;
            }
            // Seeking about in slow media mustn't start one on another.
            if self.ahead.len() + self.unwanted.len() >= OPENING {
                break;
            }
            let (reader, Cut { clip, at }) = (self.reader.clone(), cut.clone());
            let opening = std::thread::Builder::new()
                .name("studio-playback-ahead".to_owned())
                .spawn(move || {
                    let mut open = Open::new(&*reader, &clip, at, target).ok()?;
                    // The stream holds this Frame until it is asked for again.
                    // An error comes back then, too.
                    let _ = open.stream.frame_at(at);
                    Some(open)
                });
            // Without a thread, the cut opens its media when it comes.
            if let Ok(opening) = opening {
                self.ahead.push(Ahead { cut, opening });
            }
        }
    }

    /// The open stream of `clip`'s media with the least to decode to reach
    /// `at`: the one nearest behind it, or else any. One still opening is
    /// waited for only when there is no other.
    fn take(&mut self, clip: &PlaybackClip, at: Rational) -> Option<Open> {
        let same_media = |open: &Open| open.blob == clip.blob;
        let behind = (self.kept.iter().enumerate())
            .filter(|(_, open)| same_media(open) && open.at <= at)
            .map(|(index, open)| (index, open.at))
            // The first of equals: the one used last.
            .reduce(|best, next| if next.1 > best.1 { next } else { best });
        let nearest = behind
            .map(|(index, _)| index)
            .or_else(|| self.kept.iter().position(same_media));

        let ready = self.ahead.iter().position(|ahead| {
            ahead.cut.clip == *clip
                && ahead.cut.at <= at
                && behind.is_none_or(|(_, from)| ahead.cut.at > from)
                && (nearest.is_none() || ahead.opening.is_finished())
        });
        if let Some(index) = ready
            && let Ok(Some(open)) = self.ahead.swap_remove(index).opening.join()
        {
            return Some(open);
        }
        self.kept.remove(nearest?)
    }
}
