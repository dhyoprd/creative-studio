//! Jobs: the Provider-neutral request each Capability takes (ADR-0019).
//! Features build them and every adapter in `studio-ml` consumes them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
