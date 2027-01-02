//! A stable radix sort on the GPU, of 32-bit keys, each with a number that
//! belongs to it. It is built as AMD's FidelityFX Parallel Sort is.

use wgpu::BufferUsages;

use super::bound;

// The same as in `sort.wgsl` and `scan.wgsl`.
const BLOCK: u32 = 1024;
const DIGITS: u32 = 16;
const GROUP: u32 = 256;
/// How many bits of a key one turn sorts by.
const BITS: usize = 4;

/// The most pairs, as no more blocks are worked on at once.
pub(super) const MOST: u64 = 65_535 * BLOCK as u64;
/// How many bytes a key and its number take.
pub(super) const PAIR: u64 = 8;

/// Sorts any number of pairs.
#[derive(Clone)]
pub(super) struct Sort {
    count: wgpu::ComputePipeline,
    sum_up: wgpu::ComputePipeline,
    scan: wgpu::ComputePipeline,
    place: wgpu::ComputePipeline,
}

/// What sorts one buffer, one step after the other.
pub(super) struct Sorting {
    steps: Vec<Step>,
}

/// What is needed to sort so many.
pub(super) struct Buffers {
    /// Of each digit and each block, and the sums of those.
    counts: wgpu::Buffer,
    /// Where the pairs are after every other turn.
    other: wgpu::Buffer,
}

/// Where the counts and each level of sums over them begin, and how many there are.
fn levels(length: u32) -> Vec<(u32, u32)> {
    let mut levels = vec![(0, DIGITS * length.div_ceil(BLOCK))];
    while let &[.., (start, length)] = &levels[..]
        && length > GROUP
    {
        levels.push((start + length, length.div_ceil(GROUP)));
    }
    levels
}

fn buffer(device: &wgpu::Device, size: u64, usage: BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("what is sorted"),
        size,
        usage,
        mapped_at_creation: false,
    })
}

/// What a pipeline runs on, and in how many groups.
struct Step {
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    groups: u32,
}

impl Sort {
    pub(super) fn new(device: &wgpu::Device) -> Sort {
        let sort = device.create_shader_module(wgpu::include_wgsl!("sort.wgsl"));
        let scan = device.create_shader_module(wgpu::include_wgsl!("scan.wgsl"));
        let pipeline = |module, entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Sort {
            count: pipeline(&sort, "count"),
            sum_up: pipeline(&scan, "sum_up"),
            scan: pipeline(&scan, "scan"),
            place: pipeline(&sort, "place"),
        }
    }

    /// What it takes to sort `length` pairs, of which there is at least one, beside the
    /// pairs themselves. If the GPU has no memory for it, nothing may be bound of it.
    pub(super) fn buffers(device: &wgpu::Device, length: u32) -> Buffers {
        let (start, last) = levels(length).last().copied().unwrap_or_default();
        Buffers {
            counts: buffer(device, u64::from(start + last) * 4, BufferUsages::STORAGE),
            other: buffer(device, u64::from(length) * PAIR, BufferUsages::STORAGE),
        }
    }

    /// What sorts the `length` pairs of a key and a number in `pairs` by the key, with
    /// `buffers` for as many.
    pub(super) fn of(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pairs: &wgpu::Buffer,
        length: u32,
        Buffers { counts, other }: &Buffers,
    ) -> Sorting {
        let (blocks, levels) = (length.div_ceil(BLOCK), levels(length));
        let uniform = |numbers: [u32; 4]| {
            let usage = BufferUsages::UNIFORM | BufferUsages::COPY_DST;
            let uniform = buffer(device, 16, usage);
            queue.write_buffer(&uniform, 0, &numbers.map(u32::to_le_bytes).concat());
            uniform
        };
        let step = |pipeline: &wgpu::ComputePipeline, buffers: &[&wgpu::Buffer], groups| {
            let buffers: Vec<_> = buffers.iter().map(|it| it.as_entire_binding()).collect();
            Step {
                bindings: bound(device, &pipeline.get_bind_group_layout(0), &buffers),
                pipeline: pipeline.clone(),
                groups,
            }
        };
        let level = |nth: usize, pipeline| {
            let (start, length) = levels[nth];
            let above = levels.get(nth + 1);
            let is_top = u32::from(above.is_none());
            let above = above.map_or(0, |(start, _)| *start);
            let level = uniform([start, length, above, is_top]);
            step(pipeline, &[&level, counts], length.div_ceil(GROUP))
        };
        let mut steps = Vec::new();
        // An even number of turns, after which they are back in `pairs`.
        let (mut from, mut to) = (pairs, other);
        for shift in (0..u32::BITS).step_by(BITS) {
            let turn = uniform([length, blocks, shift, 0]);
            steps.push(step(&self.count, &[&turn, from, counts], blocks));
            steps.extend((0..levels.len() - 1).map(|nth| level(nth, &self.sum_up)));
            steps.extend((0..levels.len()).rev().map(|nth| level(nth, &self.scan)));
            steps.push(step(&self.place, &[&turn, from, counts, to], blocks));
            (from, to) = (to, from);
        }
        Sorting { steps }
    }
}

impl Sorting {
    pub(super) fn run(&self, pass: &mut wgpu::ComputePass<'_>) {
        for step in &self.steps {
            pass.set_pipeline(&step.pipeline);
            pass.set_bind_group(0, &step.bindings, &[]);
            pass.dispatch_workgroups(step.groups, 1, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use wgpu::util::DeviceExt as _;

    use super::*;
    use crate::renderer::Gpu;

    /// Numbers that look random and are the same everywhere.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u32 {
            // SplitMix64, of Steele, Lea and Flood.
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut mixed = self.0;
            mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (mixed ^ (mixed >> 31)) as u32
        }
    }

    /// `keys` with where they are, as the GPU sorts them.
    fn sorted(gpu: &Gpu, sort: &Sort, keys: &[u32]) -> Vec<(u32, u32)> {
        let Gpu { device, queue, .. } = gpu;
        let pairs = keys.iter().zip(0_u32..).flat_map(|(key, at)| [*key, at]);
        let pairs: Vec<u8> = pairs.flat_map(u32::to_le_bytes).collect();
        let pairs = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &pairs,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        });
        let length = keys.len() as u32;
        let buffers = Sort::buffers(device, length);
        let sorting = sort.of(device, queue, &pairs, length, &buffers);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: pairs.size(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        sorting.run(&mut encoder.begin_compute_pass(&Default::default()));
        encoder.copy_buffer_to_buffer(&pairs, 0, &readback, 0, pairs.size());
        queue.submit([encoder.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |mapped| mapped.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.get_mapped_range(..).unwrap();
        let word = |bytes: [u8; 4]| u32::from_le_bytes(bytes);
        let pairs = bytes.as_chunks::<4>().0.as_chunks::<2>().0.iter();
        pairs.map(|[key, at]| (word(*key), word(*at))).collect()
    }

    /// By a stable sort on the CPU, where those with the same key stay in order.
    #[test]
    fn the_gpu_sorts_as_the_cpu_does() {
        let gpu = Gpu::shared(None).unwrap();
        let sort = Sort::new(&gpu.device);
        // One block, several, and one or two levels of sums, mostly with a last
        // block that isn't full.
        for length in [
            1, 2, 255, 1023, 1024, 1025, 16_384, 16_385, 100_003, 300_000,
        ] {
            let mut random = Random(length);
            let mut keys = |make: &dyn Fn(u32) -> u32| -> Vec<u32> {
                (0..length).map(|_| make(random.next())).collect()
            };
            let all = [
                ("any", keys(&|number| number)),
                (
                    "a few",
                    keys(&|number| [0, 7, 1 << 31, u32::MAX][number as usize % 4]),
                ),
                ("one", keys(&|_| 0x1234_5678)),
                ("falling", (0..length as u32).rev().collect()),
            ];
            for (kind, keys) in all {
                let found = sorted(&gpu, &sort, &keys);
                let mut expected: Vec<(u32, u32)> = keys.iter().copied().zip(0..).collect();
                expected.sort_by_key(|(key, _)| *key);
                // Not as a whole, which would print them all.
                let wrong = found.iter().zip(&expected).position(|(a, b)| a != b);
                assert_eq!(wrong, None, "{kind} of {length}");
                assert_eq!(found.len(), expected.len());
            }
        }
    }
}
