// The display path (ADR-0011): a picture is drawn onto a linear canvas, and
// the canvas is tonemapped into an 8-bit display texture. Video layers reach
// the canvas through composite.wgsl's `linearise`; anything already RGB
// reaches it through `show`.

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var bilinear: sampler;
@group(0) @binding(2) var canvas: texture_2d<f32>;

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

// An RGB picture as it is. An sRGB texture is already linear when sampled, a
// float one holds linear light to begin with.
@fragment
fn show(in: Corner) -> @location(0) vec4<f32> {
    return textureSample(picture, bilinear, in.uv);
}

// Linear light to what an SDR display shows: clamped to the display's range
// and encoded with the sRGB transfer function.
@fragment
fn tonemap(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let light = textureLoad(canvas, vec2<i32>(position.xy), 0);
    let linear = clamp(light.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = linear * 12.92;
    let high = 1.055 * pow(linear, vec3<f32>(1.0 / 2.4)) - 0.055;
    return vec4<f32>(select(high, low, linear <= vec3<f32>(0.0031308)), clamp(light.a, 0.0, 1.0));
}
