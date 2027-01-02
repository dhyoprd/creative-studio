// A stable radix sort of keys and what belongs to them, four bits at a time,
// without subgroup operations. Every turn counts the digits of each block,
// `scan.wgsl` makes places of the counts, and then each block goes to its
// places.

struct Turn {
    /// How many there are to sort.
    length: u32,
    blocks: u32,
    /// Which bits it goes by.
    shift: u32,
}

const BLOCK: u32 = 1024u;
/// Of each invocation.
const SHARE: u32 = BLOCK / 256u;
const DIGITS: u32 = 16u;
const WORDS: u32 = BLOCK / 32u;

@group(0) @binding(0) var<uniform> turn: Turn;
@group(0) @binding(1) var<storage, read> before: array<vec2<u32>>;
/// Of each digit, a number for each block.
@group(0) @binding(2) var<storage, read_write> counts: array<u32>;
@group(0) @binding(3) var<storage, read_write> after: array<vec2<u32>>;

fn digit(key: u32) -> u32 {
    return (key >> turn.shift) & (DIGITS - 1u);
}

var<workgroup> tally: array<atomic<u32>, DIGITS>;

@compute @workgroup_size(256)
fn count(
    @builtin(workgroup_id) block: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
) {
    for (var n = 0u; n < SHARE; n++) {
        let at = block.x * BLOCK + local * SHARE + n;
        if at < turn.length {
            atomicAdd(&tally[digit(before[at].x)], 1u);
        }
    }
    workgroupBarrier();
    if local < DIGITS {
        counts[local * turn.blocks + block.x] = atomicLoad(&tally[local]);
    }
}

/// Of each digit, a bit for each of the block that has it.
var<workgroup> having: array<atomic<u32>, DIGITS * WORDS>;

@compute @workgroup_size(256)
fn place(
    @builtin(workgroup_id) block: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
) {
    let start = block.x * BLOCK;
    for (var n = 0u; n < SHARE; n++) {
        let nth = local * SHARE + n;
        if start + nth < turn.length {
            let word = digit(before[start + nth].x) * WORDS + nth / 32u;
            atomicOr(&having[word], 1u << (nth % 32u));
        }
    }
    workgroupBarrier();
    for (var n = 0u; n < SHARE; n++) {
        let nth = local * SHARE + n;
        if start + nth >= turn.length {
            break;
        }
        let item = before[start + nth];
        let digit = digit(item.x);
        // As many of the block come before it.
        var earlier = 0u;
        for (var word = 0u; word < nth / 32u; word++) {
            earlier += countOneBits(atomicLoad(&having[digit * WORDS + word]));
        }
        let lower = (1u << (nth % 32u)) - 1u;
        earlier += countOneBits(atomicLoad(&having[digit * WORDS + nth / 32u]) & lower);
        after[counts[digit * turn.blocks + block.x] + earlier] = item;
    }
}
