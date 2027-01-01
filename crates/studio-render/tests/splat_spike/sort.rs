//! A stable radix sort on the GPU, of 32-bit keys, each with a number that
//! belongs to it.

use crate::gpu::Gpu;

// The same as in `sort.wgsl` and `scan.wgsl`.
const BLOCK: u32 = 1024;
const DIGITS: u32 = 16;
const GROUP: u32 = 256;

pub struct Sort {
    count: wgpu::ComputePipeline,
    sum_up: wgpu::ComputePipeline,
    scan: wgpu::ComputePipeline,
    place: wgpu::ComputePipeline,
}

/// What sorts one buffer: which pipeline runs on what, and in how many
/// groups.
pub struct Sorting<'a> {
    steps: Vec<(&'a wgpu::ComputePipeline, wgpu::BindGroup, u32)>,
}

impl Sort {
    pub fn new(gpu: &Gpu) -> Sort {
        let [sort, scan] = [include_str!("sort.wgsl"), include_str!("scan.wgsl")];
        Sort {
            count: gpu.compute(sort, "count"),
            sum_up: gpu.compute(scan, "sum_up"),
            scan: gpu.compute(scan, "scan"),
            place: gpu.compute(sort, "place"),
        }
    }

    /// What sorts the first `length` pairs of a key and a number in `pairs` by
    /// the key's upper `bits`, a multiple of 8: after an even number of turns
    /// they are back in `pairs`.
    pub fn of(&self, gpu: &Gpu, pairs: &wgpu::Buffer, length: u32, bits: u32) -> Sorting<'_> {
        assert!(bits.is_multiple_of(8) && bits <= 32);
        let blocks = length.div_ceil(BLOCK);
        let mut levels = vec![(0, DIGITS * blocks)];
        while let &[.., (start, length)] = &levels[..]
            && length > GROUP
        {
            levels.push((start + length, length.div_ceil(GROUP)));
        }
        let (start, last) = *levels.last().unwrap();
        let counts = gpu.storage(u64::from(start + last) * 4);
        let other = gpu.storage(pairs.size());

        // The same for every turn.
        let scans = |gpu: &Gpu| {
            let level = |nth: usize, pipeline| {
                let (start, length) = levels[nth];
                let above = levels.get(nth + 1);
                let is_top = u32::from(above.is_none());
                let above = above.map_or(0, |(start, _)| *start);
                let level = gpu.uniform([start, length, above, is_top]);
                let bound = [(0, &level), (1, &counts)];
                step(gpu, pipeline, &bound, length.div_ceil(GROUP))
            };
            let up = (0..levels.len() - 1).map(|nth| level(nth, &self.sum_up));
            let down = (0..levels.len()).rev().map(|nth| level(nth, &self.scan));
            up.chain(down).collect::<Vec<_>>()
        };
        let mut steps = Vec::new();
        let (mut from, mut to) = (pairs, &other);
        for shift in (32 - bits..32).step_by(4) {
            let turn = gpu.uniform([length, blocks, shift, 0]);
            let bound = [(0, &turn), (1, from), (2, &counts)];
            steps.push(step(gpu, &self.count, &bound, blocks));
            steps.extend(scans(gpu));
            let bound = [(0, &turn), (1, from), (2, &counts), (3, to)];
            steps.push(step(gpu, &self.place, &bound, blocks));
            (from, to) = (to, from);
        }
        Sorting { steps }
    }
}

fn step<'a>(
    gpu: &Gpu,
    pipeline: &'a wgpu::ComputePipeline,
    buffers: &[(u32, &wgpu::Buffer)],
    groups: u32,
) -> (&'a wgpu::ComputePipeline, wgpu::BindGroup, u32) {
    let bound = gpu.bound(&pipeline.get_bind_group_layout(0), buffers);
    (pipeline, bound, groups)
}

impl Sorting<'_> {
    pub fn run(&self, pass: &mut wgpu::ComputePass<'_>) {
        for (pipeline, bound, groups) in &self.steps {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bound, &[]);
            pass.dispatch_workgroups(*groups, 1, 1);
        }
    }
}
