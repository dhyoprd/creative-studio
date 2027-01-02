// What `draw.wgsl` and `map.wgsl` both have: the eye, and Gaussians as it sees them.

struct Eye {
    /// Half of the picture's size, in pixels.
    half: vec2<f32>,
    /// What the depth of something is, and how much that falls by one over how far
    /// ahead it is.
    depth: vec2<f32>,
    /// How far from its middle the picture's edges are, a metre ahead.
    edge: vec2<f32>,
    /// The nearest and the farthest that it sees, in metres.
    reach: vec2<f32>,
}

@group(0) @binding(0) var<uniform> eye: Eye;
@group(0) @binding(1) var<storage, read> shown: array<Shown>;

/// Of the four corners of a Gaussian, from -1 to 1 along both of its sides.
fn corner_of(vertex: u32) -> vec2<f32> {
    return vec2(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - 1.0;
}

/// Where that is in the picture.
fn place_of(gaussian: Shown, corner: vec2<f32>) -> vec4<f32> {
    let across = unpack2x16float(gaussian.longer) * corner.x + unpack2x16float(gaussian.shorter) * corner.y;
    let depth = eye.depth.x - eye.depth.y / gaussian.at.z;
    return vec4(gaussian.at.xy + across / eye.half, depth, 1.0);
}

@vertex
fn all_of_it(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    return vec4(at, 0.0, 1.0);
}
