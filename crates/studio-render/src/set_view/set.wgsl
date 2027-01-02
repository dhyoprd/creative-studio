// A Set as the Set Viewport shows it: thick lines and lit triangles, in linear
// light.

struct Eye {
    // From the world to clip space.
    to_clip: mat4x4<f32>,
    // The middle of the grid, and how far from it the grid is gone.
    middle: vec3<f32>,
    reach: f32,
    // The picture's size in pixels.
    size: vec2<f32>,
}

@group(0) @binding(0) var<uniform> eye: Eye;

// What the splats in the picture came to be, for the lines, which are drawn after.
@group(1) @binding(0) var layer: texture_2d<f32>;
@group(1) @binding(1) var layer_ahead: texture_2d<f32>;

struct Drawn {
    @builtin(position) position: vec4<f32>,
    @location(0) colour: vec3<f32>,
    @location(1) at: vec3<f32>,
    // The normal of a triangle; of a line, whether it fades.
    @location(2) other: vec3<f32>,
    @location(3) ahead: f32,
}

// A line is a quad of two triangles, as wide as it says wherever it is.
@vertex
fn line(
    @builtin(vertex_index) index: u32,
    @location(0) from_there: vec3<f32>,
    @location(1) to_there: vec3<f32>,
    @location(2) colour: vec3<f32>,
    @location(3) look: vec2<f32>,
) -> Drawn {
    var begin = eye.to_clip * vec4<f32>(from_there, 1.0);
    var end = eye.to_clip * vec4<f32>(to_there, 1.0);
    var begins = from_there;
    var ends = to_there;
    // What is nearer than anything shown would turn over in the picture.
    if begin.z < 0.0 && end.z < 0.0 {
        return Drawn(vec4<f32>(0.0, 0.0, 2.0, 1.0), colour, from_there, vec3<f32>(0.0), 0.0);
    }
    if begin.z < 0.0 {
        let share = begin.z / (begin.z - end.z);
        begin = mix(begin, end, share);
        begins = mix(from_there, to_there, share);
    } else if end.z < 0.0 {
        let share = end.z / (end.z - begin.z);
        end = mix(end, begin, share);
        ends = mix(to_there, from_there, share);
    }
    let along = (end.xy / end.w - begin.xy / begin.w) * eye.size;
    let long = max(length(along), 0.0001);
    let aside = vec2<f32>(-along.y, along.x) / long * look.x / eye.size;
    // Corners 0 1 2 and 2 1 3 of the quad.
    var corners = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    let corner = corners[index];
    let is_end = corner >= 2u;
    let side = select(-1.0, 1.0, (corner & 1u) == 1u);
    var there = select(begin, end, is_end);
    there = vec4<f32>(there.xy + aside * side * there.w, there.zw);
    let fades = vec3<f32>(look.y, 0.0, 0.0);
    return Drawn(there, colour, select(begins, ends, is_end), fades, there.w);
}

@fragment
fn paint_line(in: Drawn) -> @location(0) vec4<f32> {
    let away = distance(in.at.xz, eye.middle.xz) / eye.reach;
    let left = 1.0 - in.other.x * smoothstep(0.3, 1.0, away);
    let seen = seen_among_splats(layer, layer_ahead, vec2<i32>(in.position.xy), in.ahead);
    return vec4<f32>(in.colour, left * seen);
}

@vertex
fn solid(
    @location(0) at: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) colour: vec3<f32>,
) -> Drawn {
    let position = eye.to_clip * vec4<f32>(at, 1.0);
    return Drawn(position, colour, at, normal, position.w);
}

@fragment
fn paint_solid(in: Drawn) -> @location(0) vec4<f32> {
    let light = normalize(vec3<f32>(0.4, 0.8, 0.5));
    let lit = 0.35 + 0.65 * (0.5 + 0.5 * dot(normalize(in.other), light));
    return vec4<f32>(in.colour * lit, 1.0);
}
