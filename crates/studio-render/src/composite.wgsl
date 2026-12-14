// The compositor's two passes. The canvas holds linear light; layers and the
// output are BT.709-style video, moved in and out of it with one transfer
// pair so that an untouched pixel keeps its value.

// ----- A layer onto the canvas -----

struct Source {
    // x: the luma of black, y: the luma scale, z: the chroma scale.
    range: vec4<f32>,
    // x: Kr, y: Kb of the YUV matrix. z, w: how much of the chroma plane,
    // across and down, covers the picture; an odd side's last sample
    // reaches a luma pixel past it.
    matrix_weights: vec4<f32>,
}

@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var chroma: texture_2d<f32>;
@group(0) @binding(2) var bilinear: sampler;
@group(0) @binding(3) var<uniform> source: Source;

struct Corner {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// One triangle covering the viewport.
@vertex
fn corner(@builtin(vertex_index) index: u32) -> Corner {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return Corner(vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), uv);
}

fn to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let low = rgb / 12.92;
    let high = pow((rgb + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, rgb <= vec3<f32>(0.04045));
}

@fragment
fn linearise(in: Corner) -> @location(0) vec4<f32> {
    let y = (textureSample(luma, bilinear, in.uv).r - source.range.x) * source.range.y;
    let at = in.uv * source.matrix_weights.zw;
    let uv = (textureSample(chroma, bilinear, at).rg - vec2<f32>(128.0 / 255.0)) * source.range.z;
    let kr = source.matrix_weights.x;
    let kb = source.matrix_weights.y;
    let r = y + 2.0 * (1.0 - kr) * uv.y;
    let b = y + 2.0 * (1.0 - kb) * uv.x;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
    return vec4<f32>(to_linear(clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
}

// ----- The canvas to NV12 -----

struct Size {
    width: u32,
    height: u32,
    // Bytes in one NV12 frame of that size.
    len: u32,
}

@group(0) @binding(4) var canvas: texture_2d<f32>;
@group(0) @binding(5) var<storage, read_write> packed: array<u32>;
@group(0) @binding(6) var<uniform> size: Size;

const KR: f32 = 0.2126;
const KB: f32 = 0.0722;

// The video signal of a canvas pixel, clamped to the canvas.
fn signal(x: u32, y: u32) -> vec3<f32> {
    let at = vec2<u32>(min(x, size.width - 1u), min(y, size.height - 1u));
    let linear = clamp(textureLoad(canvas, at, 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = linear * 12.92;
    let high = 1.055 * pow(linear, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(high, low, linear <= vec3<f32>(0.0031308));
}

fn weigh(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(KR, 1.0 - KR - KB, KB));
}

fn sample_of(value: f32) -> u32 {
    return u32(clamp(round(value), 0.0, 255.0));
}

// Byte `index` of the NV12 frame: a luma sample, or U or V of a 2x2 block.
fn byte(index: u32) -> u32 {
    let lumas = size.width * size.height;
    if index >= size.len {
        return 0u;
    }
    if index < lumas {
        return sample_of(16.0 + 219.0 * weigh(signal(index % size.width, index / size.width)));
    }
    let at = index - lumas;
    let row = 2u * ((size.width + 1u) / 2u);
    let x = (at % row) / 2u * 2u;
    let y = at / row * 2u;
    let rgb = 0.25 * (signal(x, y) + signal(x + 1u, y) + signal(x, y + 1u) + signal(x + 1u, y + 1u));
    if at % 2u == 0u {
        return sample_of(128.0 + 224.0 * (rgb.b - weigh(rgb)) / (2.0 * (1.0 - KB)));
    }
    return sample_of(128.0 + 224.0 * (rgb.r - weigh(rgb)) / (2.0 * (1.0 - KR)));
}

@compute @workgroup_size(64)
fn pack_nv12(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let word = id.x + id.y * groups.x * 64u;
    if word >= arrayLength(&packed) {
        return;
    }
    let first = 4u * word;
    packed[word] = byte(first) | (byte(first + 1u) << 8u) | (byte(first + 2u) << 16u)
        | (byte(first + 3u) << 24u);
}
