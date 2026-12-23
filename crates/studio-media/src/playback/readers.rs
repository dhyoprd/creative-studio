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

/// A stream being opened, and decoded to its Frame at `at`, on a thread.
struct Ahead {
    blob: BlobHash,
    at: Rational,
    /// Gives `None` if it can't be opened. Whoever needs it then opens it
    /// again, and reports why it can't.
    opening: JoinHandle<Option<Open>>,
}

pub(super) struct Readers {
    reader: Arc<dyn MediaReader>,
    /// The streams used, the latest first.
    kept: VecDeque<Open>,
    ahead: Vec<Ahead>,
}

impl Readers {
    pub(super) fn new(reader: Arc<dyn MediaReader>) -> Readers {
        Readers {
            reader,
            kept: VecDeque::new(),
            ahead: Vec::new(),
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
        let mut open = match self.take(&clip.blob, at) {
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

    /// Makes ready the Frame that each of `cuts` starts with, a Clip and a
    /// time in its media, and forgets any made ready that is not among them.
    pub(super) fn look_ahead(&mut self, cuts: &[(&PlaybackClip, Rational)], target: (u32, u32)) {
        self.ahead.retain(|ahead| {
            cuts.iter()
                .any(|(clip, at)| clip.blob == ahead.blob && *at == ahead.at)
        });
        for &(clip, at) in cuts {
            let ready = |ahead: &Ahead| ahead.blob == clip.blob && ahead.at == at;
            if self.ahead.iter().any(ready) {
                continue;
            }
            let (reader, clip) = (self.reader.clone(), clip.clone());
            let blob = clip.blob;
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
                self.ahead.push(Ahead { blob, at, opening });
            }
        }
    }

    /// The open stream of `blob` with the least to decode to reach `at`: the
    /// one nearest behind it, or else any.
    fn take(&mut self, blob: &BlobHash, at: Rational) -> Option<Open> {
        let behind = |from: Rational| from <= at;
        let kept = (self.kept.iter().enumerate())
            .filter(|(_, open)| open.blob == *blob && behind(open.at))
            .map(|(index, open)| (index, open.at))
            // The first of equals: the one used last.
            .reduce(|best, next| if next.1 > best.1 { next } else { best });
        let ahead = (self.ahead.iter().enumerate())
            .filter(|(_, ahead)| ahead.blob == *blob && behind(ahead.at))
            .map(|(index, ahead)| (index, ahead.at))
            .max_by_key(|&(_, at)| at);
        if let Some((index, from)) = ahead
            && kept.is_none_or(|(_, kept)| from > kept)
            && let Ok(Some(open)) = self.ahead.swap_remove(index).opening.join()
        {
            return Some(open);
        }
        let index = match kept {
            Some((index, _)) => index,
            None => self.kept.iter().position(|open| open.blob == *blob)?,
        };
        self.kept.remove(index)
    }
}
