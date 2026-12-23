//! Which media keeps missing its deadlines, and so wants a Proxy. A frame late
//! now and then, as when the machine is briefly busy, is no reason for one.

use std::collections::BTreeMap;

use studio_core::BlobHash;

/// How many misses make media too slow to play.
const MISSES: u32 = 3;
/// How many frames in a row on time clear the misses before them.
const FORGIVEN_AFTER: u32 = 48;

#[derive(Default)]
pub(super) struct Deadlines {
    media: BTreeMap<BlobHash, Tally>,
}

#[derive(Default)]
struct Tally {
    misses: u32,
    on_time: u32,
}

impl Deadlines {
    /// `blob` showed a frame on time.
    pub(super) fn met(&mut self, blob: &BlobHash) {
        // Only media with misses to clear has a tally.
        if let Some(tally) = self.media.get_mut(blob) {
            tally.on_time += 1;
            if tally.on_time >= FORGIVEN_AFTER {
                self.media.remove(blob);
            }
        }
    }

    /// `blob` missed a deadline. Whether it keeps missing them.
    pub(super) fn missed(&mut self, blob: &BlobHash) -> bool {
        let tally = self.media.entry(*blob).or_default();
        tally.on_time = 0;
        tally.misses = tally.misses.saturating_add(1);
        tally.misses >= MISSES
    }
}
