//! The [`PreviewSink`] of an engine with no viewport.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use studio_core::{Frame, FrameStreamId, PreviewSink};

/// Keeps each stream's latest Frame in host memory, for a client to fetch.
#[derive(Debug, Default)]
pub struct HeadlessPreviews {
    next: AtomicU64,
    latest: Mutex<BTreeMap<FrameStreamId, Frame>>,
}

impl HeadlessPreviews {
    pub fn new() -> HeadlessPreviews {
        HeadlessPreviews::default()
    }

    /// The last Frame pushed to `stream`.
    pub fn latest(&self, stream: FrameStreamId) -> Option<Frame> {
        self.frames().get(&stream).cloned()
    }

    fn frames(&self) -> MutexGuard<'_, BTreeMap<FrameStreamId, Frame>> {
        // Every update is a single insert.
        self.latest.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl PreviewSink for HeadlessPreviews {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(self.next.fetch_add(1, Ordering::Relaxed))
    }

    fn push(&self, stream: FrameStreamId, frame: &Frame) {
        self.frames().insert(stream, frame.clone());
    }
}
