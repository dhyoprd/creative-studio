// What lights a Set: its lights, and what is all around it.

struct Surroundings {
    // What the pictures of it are multiplied by.
    brightness: vec3<f32>,
    // How far they are turned to the left, as a share of all the way around.
    turn: f32,
    // From the eye to the middle of the picture that is drawn, and from there to
    // its right and its upper edge.
    ahead: vec3<f32>,
    lights: f32,
    right: vec3<f32>,
    // How many times half as large the surroundings are seen.
    smaller: f32,
    up: vec3<f32>,
    // The last size of `mirrored`, which is of the roughest surface.
    roughest: f32,
}

struct Light {
    // From the eye. A light that is nowhere has none.
    position: vec3<f32>,
    is_somewhere: f32,
    // Of length 1.
    direction: vec3<f32>,
    // How its cone fades: by how much the cosine of the angle from its direction is
    // multiplied, and what is added then.
    fades: f32,
    // In candela, or lux for one that is nowhere.
    color: vec3<f32>,
    fades_from: f32,
}

@group(0) @binding(0) var<uniform> surroundings: Surroundings;
@group(0) @binding(1) var<storage, read> lights: array<Light>;
// As they are seen, as surfaces of each roughness mirror them, and all the light
// that falls on a surface which faces each way, as a share of what it is at most.
@group(0) @binding(2) var seen: texture_2d<f32>;
@group(0) @binding(3) var mirrored: texture_2d<f32>;
@group(0) @binding(4) var fallen: texture_2d<f32>;
@group(0) @binding(5) var all_around: sampler;

fn turned(direction: vec3<f32>) -> vec2<f32> {
    return place_of(direction) + vec2<f32>(surroundings.turn, 0.0);
}

fn light_mirrored(direction: vec3<f32>, roughness: f32) -> vec3<f32> {
    let size = roughness * surroundings.roughest;
    return textureSampleLevel(mirrored, all_around, turned(direction), size).rgb
        * surroundings.brightness;
}

fn light_fallen(normal: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(fallen, all_around, turned(normal), 0.0).rgb
        * surroundings.brightness;
}

// The most that the canvas holds, which is far more than is shown.
const BRIGHTEST = 60000.0;

struct Behind {
    @builtin(position) position: vec4<f32>,
    @location(0) towards: vec3<f32>,
}

// One triangle that covers the picture, as far away as anything is shown.
@vertex
fn behind(@builtin(vertex_index) index: u32) -> Behind {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    let towards = surroundings.ahead + surroundings.right * at.x + surroundings.up * at.y;
    return Behind(vec4<f32>(at, 1.0, 1.0), towards);
}

@fragment
fn paint_behind(in: Behind) -> @location(0) vec4<f32> {
    let at = turned(normalize(in.towards));
    let light = textureSampleLevel(seen, all_around, at, surroundings.smaller).rgb;
    return vec4<f32>(min(light * surroundings.brightness, vec3<f32>(BRIGHTEST)), 1.0);
}
