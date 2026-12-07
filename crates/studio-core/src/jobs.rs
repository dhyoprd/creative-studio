//! Jobs: the Provider-neutral request each Capability takes (ADR-0019),
//! and what a Provider says about a Job it runs. Features build requests and
//! every adapter in `studio-ml` consumes them.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::media::MediaWriter;
use crate::model::{EditRate, Format};
use crate::time::Rational;

/// One serde variant per Capability. Adding a Capability adds a variant.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "capability", rename_all = "snake_case")]
pub enum JobRequest {
    /// Video from a text prompt. The frame size and rate are the project's
    /// primary Format and Edit Rate, which compile resolves into the Node's
    /// params; they refine ADR-0019's shape additively. The camera joins
    /// with Camera Paths (M4).
    TextToVideo {
        prompt: String,
        /// Seconds.
        duration: Rational,
        frame_size: Format,
        rate: EditRate,
        seed: u64,
    },
}

/// A Job's id, as the Provider that runs it assigned it.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct JobId(pub String);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where a Job is at, as its Provider reports it on a poll.
#[derive(Debug, Clone, PartialEq)]
pub enum JobStatus {
    /// Still running, `progress` of the way through, from 0 to 1.
    Running { progress: f32 },
    /// Finished. Its outputs are files in the Job's [`JobWorkspace`], for the
    /// Job layer to ingest byte-exact as Assets (ADR-0015).
    Succeeded { outputs: Vec<PathBuf> },
    /// Finished without a result, for `reason`.
    Failed { reason: String },
}

impl JobStatus {
    /// Whether the Job has finished, one way or the other. A finished Job
    /// stays finished: polling it again reports the same status.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, JobStatus::Running { .. })
    }
}

/// What the Job layer gives a Provider for one Job: a folder of its own to
/// put the Job's output files in, and the writer to encode media with.
#[derive(Clone)]
pub struct JobWorkspace {
    /// An existing folder that only this Job writes to.
    pub dir: PathBuf,
    /// `studio-media`'s writer, from [`Services`](crate::Services).
    pub media_writer: Arc<dyn MediaWriter>,
}

impl fmt::Debug for JobWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobWorkspace")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_to_video_request_carries_its_frame_size_and_rate() {
        let request = JobRequest::TextToVideo {
            prompt: "A lighthouse at dusk".into(),
            duration: Rational::whole(4),
            frame_size: Format::new(1080, 1920).unwrap(),
            rate: EditRate::new(24, 1).unwrap(),
            seed: 7,
        };

        let json = serde_json::to_value(&request).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "capability": "text_to_video",
                "prompt": "A lighthouse at dusk",
                "duration": { "num": 4, "den": 1 },
                "frame_size": { "width": 1080, "height": 1920 },
                "rate": { "num": 24, "den": 1 },
                "seed": 7
            })
        );
        assert_eq!(serde_json::from_value::<JobRequest>(json).unwrap(), request);
    }
}
