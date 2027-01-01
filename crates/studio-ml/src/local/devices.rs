//! What this machine can run Models on, looked for once when the engine
//! starts (ADR-0022, ADR-0035).
//!
//! Every device has one queue and one set of loaded Models of its own, which
//! every Job on it shares.

use std::sync::Arc;

use candle_core::Device;
use studio_core::{ComputeDevice, DeviceNeed, DeviceTier, Machine, UnavailableTier};

use super::queue::Queue;
use super::residents::Residents;
use crate::onnx_runtime;

/// The devices of this machine.
#[derive(Clone)]
pub struct Devices {
    computes: Vec<Arc<Compute>>,
    /// Those that candle doesn't compute on.
    others: Vec<ComputeDevice>,
    unavailable: Vec<UnavailableTier>,
}

/// A device that candle computes on.
pub(super) struct Compute {
    has: ComputeDevice,
    pub device: Device,
    /// Who computes on it, one Job at a time.
    pub queue: Queue,
    pub residents: Residents,
}

impl Compute {
    /// What a Model on ONNX Runtime runs on, for a Job that has this device. It
    /// has no tier of its own for Metal.
    pub fn onnx_tier(&self) -> onnx_runtime::DeviceTier {
        match self.has.tier {
            DeviceTier::Cuda => onnx_runtime::DeviceTier::Cuda,
            DeviceTier::CoreMl => onnx_runtime::DeviceTier::CoreMl,
            DeviceTier::Cpu | DeviceTier::Metal => onnx_runtime::DeviceTier::Cpu,
        }
    }

    fn new(tier: DeviceTier, vram_bytes: Option<u64>, device: Device) -> Compute {
        Compute {
            has: ComputeDevice { tier, vram_bytes },
            device,
            queue: Queue::default(),
            residents: Residents::new(vram_bytes),
        }
    }
}

impl Devices {
    /// Looks for all of them. It takes a moment, as a GPU is set up here.
    pub fn detect() -> Devices {
        let mut devices = Devices::cpu_only();
        devices.unavailable.clear();
        for (tier, found) in [(DeviceTier::Metal, metal()), (DeviceTier::Cuda, cuda())] {
            match found {
                Ok(compute) => devices.computes.push(Arc::new(compute)),
                Err(reason) => devices.unavailable.push(UnavailableTier { tier, reason }),
            }
        }
        if APPLE_SILICON {
            // ONNX Runtime uses it, and shares the machine's memory.
            devices.others.push(ComputeDevice {
                tier: DeviceTier::CoreMl,
                vram_bytes: None,
            });
        } else {
            devices.unavailable.push(UnavailableTier {
                tier: DeviceTier::CoreMl,
                reason: NOT_A_MAC.to_owned(),
            });
        }
        devices
    }

    /// Only the CPU, whatever else there is: Endpoints that need more are
    /// ruled out.
    pub fn cpu_only() -> Devices {
        let unavailable = [DeviceTier::Metal, DeviceTier::CoreMl, DeviceTier::Cuda];
        Devices {
            computes: vec![Arc::new(Compute::new(DeviceTier::Cpu, None, Device::Cpu))],
            others: Vec::new(),
            unavailable: unavailable
                .map(|tier| UnavailableTier {
                    tier,
                    reason: "the engine was told to use the CPU only".to_owned(),
                })
                .into(),
        }
    }

    /// Only the GPU of this Mac, for tests of what depends on the device.
    /// There is none on another machine, nor in some virtual ones.
    #[cfg(feature = "test-provider")]
    pub fn metal_only() -> Option<Devices> {
        let metal = metal().ok()?;
        Some(Devices {
            computes: vec![Arc::new(metal)],
            others: Vec::new(),
            unavailable: Vec::new(),
        })
    }

    /// Only a CPU, on which the parts of a Model and the work on them may take
    /// `room` bytes, for tests of what becomes of a Job that doesn't fit.
    /// Routing isn't told, as it isn't of a GPU that others fill up.
    #[cfg(feature = "test-provider")]
    pub fn cpu_with_room(room: u64) -> Devices {
        let mut cpu = Compute::new(DeviceTier::Cpu, None, Device::Cpu);
        cpu.residents = Residents::new(Some(room));
        Devices {
            computes: vec![Arc::new(cpu)],
            ..Devices::cpu_only()
        }
    }

    /// What Routing goes by.
    pub fn machine(&self) -> Machine {
        let computes = self.computes.iter().map(|compute| compute.has);
        Machine {
            devices: computes.chain(self.others.iter().copied()).collect(),
            unavailable: self.unavailable.clone(),
        }
    }

    /// The one to run a Model on that needs one of `needs`, the first that
    /// can be met.
    pub(super) fn for_needs(&self, needs: &[DeviceNeed]) -> Option<&Arc<Compute>> {
        let meeting = |need| self.computes.iter().find(|compute| compute.has.meets(need));
        needs.iter().find_map(meeting)
    }
}

const APPLE_SILICON: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
/// As with every reason, it carries on "Metal isn't available: ".
const NOT_A_MAC: &str = "it takes a Mac with Apple silicon";

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn metal() -> Result<Compute, String> {
    Err(NOT_A_MAC.to_owned())
}

/// The Mac's GPU. It shares the machine's memory, of which macOS says how much
/// it may use without slowing down.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn metal() -> Result<Compute, String> {
    // candle panics without one, as in some virtual machines.
    if candle_metal_kernels::metal::Device::all().is_empty() {
        return Err("macOS offers no GPU".to_owned());
    }
    let device = Device::new_metal(0).map_err(|error| cannot_be_set_up(&error))?;
    let memory = match &device {
        Device::Metal(metal) => metal.metal_device().recommended_max_working_set_size(),
        _ => 0,
    };
    Ok(Compute::new(DeviceTier::Metal, Some(memory as u64), device))
}

/// The Mac's GPU for a test, if there is one.
#[cfg(all(test, feature = "test-provider"))]
pub(super) fn metal_device() -> Option<Device> {
    Some(Devices::metal_only()?.computes[0].device.clone())
}

#[cfg(not(feature = "cuda"))]
fn cuda() -> Result<Compute, String> {
    Err("this build leaves it out".to_owned())
}

/// The first NVIDIA GPU, with all the memory it has: what others use of it
/// changes all the time.
#[cfg(feature = "cuda")]
fn cuda() -> Result<Compute, String> {
    use candle_core::cuda_backend::cudarc::driver::CudaContext;

    let found = CudaContext::device_count();
    let count = found.map_err(|error| format!("NVIDIA's driver says {error:?}"))?;
    if count == 0 {
        return Err("no NVIDIA GPU was found".to_owned());
    }
    let unknown = |error| format!("the GPU can't be looked at: {error:?}");
    let context = CudaContext::new(0).map_err(unknown)?;
    new_enough(context.compute_capability().map_err(unknown)?)?;
    let memory = context.total_mem().map_err(unknown)?;
    let device = Device::new_cuda(0).map_err(|error| cannot_be_set_up(&error))?;
    Ok(Compute::new(DeviceTier::Cuda, Some(memory as u64), device))
}

/// Ampere's, the oldest GPUs with bf16, which candle's kernels are compiled for
/// (ADR-0035).
#[cfg(any(feature = "cuda", test))]
const OLDEST_CUDA: (i32, i32) = (8, 0);

/// Whether an NVIDIA GPU of this compute capability can run our kernels.
#[cfg(any(feature = "cuda", test))]
fn new_enough(capability: (i32, i32)) -> Result<(), String> {
    if capability >= OLDEST_CUDA {
        return Ok(());
    }
    let ((oldest, minor), (major, its_minor)) = (OLDEST_CUDA, capability);
    Err(format!(
        "it takes an NVIDIA GPU of the RTX 30 series (Ampere, compute capability \
         {oldest}.{minor}) or newer, and this one has {major}.{its_minor}"
    ))
}

#[cfg(any(feature = "cuda", all(target_os = "macos", target_arch = "aarch64")))]
fn cannot_be_set_up(error: &candle_core::Error) -> String {
    format!("the GPU can't be set up: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [DeviceTier; 4] = [
        DeviceTier::Cpu,
        DeviceTier::Metal,
        DeviceTier::CoreMl,
        DeviceTier::Cuda,
    ];

    /// Whatever machine this runs on.
    #[test]
    fn every_tier_is_there_or_the_machine_says_why_not() {
        for devices in [Devices::detect(), Devices::cpu_only()] {
            let machine = devices.machine();
            for tier in ALL {
                let there = machine.devices.iter().filter(|has| has.tier == tier);
                let lacks = machine.unavailable.iter().filter(|lack| lack.tier == tier);
                let reasons: Vec<_> = lacks.map(|lack| lack.reason.as_str()).collect();
                assert_eq!(there.count() + reasons.len(), 1, "{tier}: {machine:?}");
                assert!(reasons.iter().all(|reason| !reason.is_empty()));
            }
            assert_eq!(machine.devices[0], Machine::default().devices[0]);
        }
        if !cfg!(feature = "cuda") {
            let lacks = Devices::detect().machine().unavailable;
            let cuda = lacks.iter().find(|lack| lack.tier == DeviceTier::Cuda);
            assert_eq!(cuda.unwrap().reason, "this build leaves it out");
        }
    }

    #[test]
    fn an_nvidia_gpu_older_than_ampere_is_told_why_it_isnt_used() {
        for ampere_or_newer in [(8, 0), (8, 6), (8, 9), (12, 0)] {
            assert_eq!(new_enough(ampere_or_newer), Ok(()));
        }
        for older in [(6, 1), (7, 0), (7, 5)] {
            assert!(new_enough(older).is_err(), "{older:?}");
        }
        assert_eq!(
            new_enough((7, 5)).unwrap_err(),
            "it takes an NVIDIA GPU of the RTX 30 series (Ampere, compute capability 8.0) \
             or newer, and this one has 7.5"
        );
    }

    #[test]
    fn a_model_runs_on_the_first_device_that_meets_a_need_of_its() {
        let gib = |gib: u64| Some(gib << 30);
        let need = |tier, vram_bytes| DeviceNeed { tier, vram_bytes };
        let mut devices = Devices::cpu_only();
        let gpu = Compute::new(DeviceTier::Cuda, gib(8), Device::Cpu);
        devices.computes.push(Arc::new(gpu));
        let chosen = |needs: &[DeviceNeed]| devices.for_needs(needs).map(|found| found.has.tier);

        let (cpu, small) = (need(DeviceTier::Cpu, None), need(DeviceTier::Cuda, gib(8)));
        let (large, metal) = (
            need(DeviceTier::Cuda, gib(9)),
            need(DeviceTier::Metal, None),
        );
        assert_eq!(chosen(&[small, cpu]), Some(DeviceTier::Cuda));
        assert_eq!(chosen(&[large, metal, cpu]), Some(DeviceTier::Cpu));
        assert_eq!(chosen(&[large, metal]), None);
    }
}
