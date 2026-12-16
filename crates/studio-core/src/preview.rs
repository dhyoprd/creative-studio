//! Previews (ADR-0011): pixels stay with the engine that owns them, and
//! events carry only a [`FrameStreamId`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::media::Frame;

/// A stream of preview Frames within an engine session.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct FrameStreamId(pub u64);

/// Where preview Frames go. `studio-render` implements it (ADR-0018).
pub trait PreviewSink: Send + Sync {
    /// A new, empty stream.
    fn open_stream(&self) -> FrameStreamId;

    /// Shows `frame` as the latest of `stream`.
    fn push(&self, stream: FrameStreamId, frame: &Frame);
}
