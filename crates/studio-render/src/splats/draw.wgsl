// Gaussians from the farthest to the nearest, in a layer of their own, and that
// layer over what there is of a picture. A pixel of the layer is one sample, where
// the picture has several.

@group(0) @binding(2) var<storage, read> order: array<vec2<u32>>;

/// The farthest that a half still holds, in metres.
const FARTHEST: f32 = 60000.0;

/// How far ahead something of this depth is, in metres.
fn ahead(depth: f32) -> f32 {
    return eye.depth.y / (eye.depth.x - depth);
}

struct Corner {
    @builtin(position) at: vec4<f32>,
    /// In standard deviations.
    @location(0) from_middle: vec2<f32>,
    @location(1) @interpolate(flat) colour: vec4<f32>,
    @location(2) @interpolate(flat) ahead: f32,
}

@vertex
fn corner(@builtin(vertex_index) vertex: u32, @builtin(instance_index) nth: u32) -> Corner {
    let gaussian = shown[order[nth].y];
    let side = corner_of(vertex);
    var corner: Corner;
    corner.at = place_of(gaussian, side);
    corner.from_middle = side * REACH;
    corner.colour = vec4(unpack2x16float(gaussian.colour.x), unpack2x16float(gaussian.colour.y));
    corner.ahead = min(gaussian.at.z, FARTHEST);
    return corner;
}

struct Painted {
    @location(0) colour: vec4<f32>,
    @location(1) ahead: vec4<f32>,
}

@fragment
fn paint(corner: Corner) -> Painted {
    let from_middle = dot(corner.from_middle, corner.from_middle);
    if from_middle > REACH * REACH {
        discard;
    }
    let covers = corner.colour.a * exp(-0.5 * from_middle);
    return Painted(
        vec4(corner.colour.rgb * covers, covers),
        vec4(corner.ahead * covers, 0.0, 0.0, covers),
    );
}

/// Of the picture so far, in each sample.
@group(1) @binding(0) var depths: texture_depth_multisampled_2d;
@group(1) @binding(1) var layer: texture_2d<f32>;
@group(1) @binding(2) var layer_ahead: texture_2d<f32>;

/// Splats are there as far as any sample of the pixel lets them be seen.
@fragment
fn farthest(@builtin(position) at: vec4<f32>) -> @builtin(frag_depth) f32 {
    var farthest = 0.0;
    for (var nth = 0; nth < i32(textureNumSamples(depths)); nth++) {
        farthest = max(farthest, textureLoad(depths, vec2<i32>(at.xy), nth));
    }
    return farthest;
}

/// How much farther ahead than a sample splats may be that are still taken to be
/// before it, as a half rounds.
const ROUNDED: f32 = 1.01;

/// What they came to be as sRGB encodes it, as the light that it is, in each sample
/// that they are before.
@fragment
fn lay(
    @builtin(position) at: vec4<f32>,
    @builtin(sample_index) nth: u32,
) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    let found = textureLoad(layer, pixel, 0);
    let behind = ahead(textureLoad(depths, pixel, i32(nth)));
    if found.a <= 0.0 || textureLoad(layer_ahead, pixel, 0).r > behind * found.a * ROUNDED {
        discard;
    }
    let colour = clamp(found.rgb / found.a, vec3(0.0), vec3(1.0));
    let high = pow((colour + 0.055) / 1.055, vec3(2.4));
    let light = select(high, colour / 12.92, colour <= vec3(0.04045));
    return vec4(light * found.a, found.a);
}
