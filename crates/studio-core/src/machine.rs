//! What a local Endpoint needs of the machine it runs on, and what the
//! machine has (ADR-0022, ADR-0023). Core only compares the two: the
//! catalog says the one, and the composition root tells the engine the other.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A way to run a local Model.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DeviceTier {
    Cpu,
    Metal,
    CoreMl,
    Cuda,
}

impl fmt::Display for DeviceTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DeviceTier::Cpu => "CPU",
            DeviceTier::Metal => "Metal",
            DeviceTier::CoreMl => "Core ML",
            DeviceTier::Cuda => "CUDA",
        })
    }
}

/// A device an Endpoint can run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct DeviceNeed {
    pub tier: DeviceTier,
    /// The bytes of video memory it takes there, if it needs a certain amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
}

/// A device this machine has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ComputeDevice {
    pub tier: DeviceTier,
    /// The bytes of video memory Models may use on it. `None` if it has none
    /// of its own, or nobody could tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_bytes: Option<u64>,
}

impl ComputeDevice {
    /// Whether it is what `need` asks for. An amount of memory nobody could
    /// tell is not enough.
    pub fn meets(&self, need: &DeviceNeed) -> bool {
        let enough = need
            .vram_bytes
            .is_none_or(|need| self.vram_bytes.is_some_and(|has| has >= need));
        self.tier == need.tier && enough
    }
}

/// A tier this machine can't run Models on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct UnavailableTier {
    pub tier: DeviceTier,
    /// Why not, for people to read. It carries on "Metal isn't available: ".
    pub reason: String,
}

/// The devices of the machine the engine runs on, looked for once when it
/// starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub devices: Vec<ComputeDevice>,
    /// The tiers it has no device of.
    pub unavailable: Vec<UnavailableTier>,
}

/// What every machine has: a CPU.
impl Default for Machine {
    fn default() -> Machine {
        Machine {
            devices: vec![ComputeDevice {
                tier: DeviceTier::Cpu,
                vram_bytes: None,
            }],
            unavailable: Vec::new(),
        }
    }
}

impl Machine {
    /// Whether one of its devices meets one of `needs`. No needs are always
    /// met.
    pub(crate) fn meets_any(&self, needs: &[DeviceNeed]) -> bool {
        let met = |need| self.devices.iter().any(|device| device.meets(need));
        needs.is_empty() || needs.iter().any(met)
    }

    /// Those of `needs`' tiers it doesn't have at all, with why.
    pub(crate) fn lacks(&self, needs: &[DeviceNeed]) -> Vec<UnavailableTier> {
        let needed = |lacks: &&UnavailableTier| needs.iter().any(|need| need.tier == lacks.tier);
        self.unavailable.iter().filter(needed).cloned().collect()
    }
}

/// `tier`, with its memory if that is known, for people to read.
fn device(f: &mut fmt::Formatter<'_>, tier: DeviceTier, vram_bytes: Option<u64>) -> fmt::Result {
    const GIB: f64 = (1u64 << 30) as f64;
    match vram_bytes {
        Some(bytes) => write!(f, "{tier} with {:.1} GiB", bytes as f64 / GIB),
        None => write!(f, "{tier}"),
    }
}

impl fmt::Display for DeviceNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        device(f, self.tier, self.vram_bytes)
    }
}

impl fmt::Display for ComputeDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        device(f, self.tier, self.vram_bytes)
    }
}
