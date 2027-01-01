// The same as in `project.wgsl`, and so is how deep something is.
struct View {
    to_eye: mat4x4<f32>,
    at: vec3<f32>,
    length: u32,
    size: vec2<f32>,
    focal: f32,
    degree: u32,
    near: f32,
    far: f32,
}

// The same as in `project.wgsl`.
struct Shown {
    at: vec3<f32>,
    longer: u32,
    shorter: u32,
    colour: vec2<u32>,
}

@group(0) @binding(0) var<uniform> eye: View;
@group(0) @binding(1) var<storage, read> shown: array<Shown>;
@group(0) @binding(2) var<storage, read> order: array<vec2<u32>>;

/// As in `project.wgsl`.
const REACH: f32 = 3.0;

struct Corner {
    @builtin(position) at: vec4<f32>,
    /// In standard deviations.
    @location(0) from_middle: vec2<f32>,
    @location(1) @interpolate(flat) colour: vec4<f32>,
}

@vertex
fn corner(@builtin(vertex_index) vertex: u32, @builtin(instance_index) nth: u32) -> Corner {
    let splat = shown[order[nth].y];
    let side = vec2(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - 1.0;
    let across = unpack2x16float(splat.longer) * side.x + unpack2x16float(splat.shorter) * side.y;
    var corner: Corner;
    corner.at = vec4(splat.at.xy + across * 2.0 / eye.size, splat.at.z, 1.0);
    corner.from_middle = side * REACH;
    corner.colour = vec4(unpack2x16float(splat.colour.x), unpack2x16float(splat.colour.y));
    return corner;
}

@fragment
fn paint(corner: Corner) -> @location(0) vec4<f32> {
    let away = dot(corner.from_middle, corner.from_middle);
    if away > REACH * REACH {
        discard;
    }
    let covers = corner.colour.a * exp(-0.5 * away);
    return vec4(corner.colour.rgb * covers, covers);
}

struct Solid {
    @builtin(position) at: vec4<f32>,
    @location(0) colour: vec3<f32>,
}

@vertex
fn solid(@location(0) at: vec3<f32>, @location(1) colour: vec3<f32>) -> Solid {
    let seen = (eye.to_eye * vec4(at, 1.0)).xyz;
    let away = -seen.z;
    let depth = eye.far * (away - eye.near) / (eye.far - eye.near);
    return Solid(vec4(seen.xy * eye.focal * 2.0 / eye.size, depth, away), colour);
}

@fragment
fn paint_solid(solid: Solid) -> @location(0) vec4<f32> {
    return vec4(solid.colour, 1.0);
}
