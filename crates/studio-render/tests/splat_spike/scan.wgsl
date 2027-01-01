// Makes each number the sum of those before it. Where there are more than a
// workgroup has, each 256 are summed up into a level above, which is done first.

struct Level {
    start: u32,
    length: u32,
    above: u32,
    is_top: u32,
}

@group(0) @binding(0) var<uniform> level: Level;
@group(0) @binding(1) var<storage, read_write> counts: array<u32>;

var<workgroup> total: atomic<u32>;

@compute @workgroup_size(256)
fn sum_up(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
) {
    let at = group.x * 256u + local;
    if at < level.length {
        atomicAdd(&total, counts[level.start + at]);
    }
    workgroupBarrier();
    if local == 0u {
        counts[level.above + group.x] = atomicLoad(&total);
    }
}

var<workgroup> sums: array<u32, 512>;

@compute @workgroup_size(256)
fn scan(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
) {
    let at = group.x * 256u + local;
    if local > 0u && at - 1u < level.length {
        sums[local] = counts[level.start + at - 1u];
    }
    storageBarrier();
    workgroupBarrier();
    for (var round = 0u; round < 8u; round++) {
        let read = (round & 1u) * 256u;
        let step = 1u << round;
        var sum = sums[read + local];
        if local >= step {
            sum += sums[read + local - step];
        }
        sums[256u - read + local] = sum;
        workgroupBarrier();
    }
    if at < level.length {
        var earlier = 0u;
        if level.is_top == 0u {
            earlier = counts[level.above + group.x];
        }
        counts[level.start + at] = earlier + sums[local];
    }
}
