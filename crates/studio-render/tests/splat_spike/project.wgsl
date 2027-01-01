// What a pixel needs to know of each Gaussian, and how far away it is.

// The same as in `draw.wgsl`.
struct View {
    to_eye: mat4x4<f32>,
    at: vec3<f32>,
    length: u32,
    /// In pixels.
    size: vec2<f32>,
    focal: f32,
    degree: u32,
    near: f32,
    far: f32,
}

struct Splat {
    at: vec3<f32>,
    /// Halves: red and green, blue and opacity.
    colour: vec2<u32>,
    /// Halves: the logarithms of its three scales, and its turn's x.
    scale: vec2<u32>,
    /// The turn's y and z. Its w is what is left of 1.
    turn: u32,
}

// The same as in `draw.wgsl`.
struct Shown {
    /// In clip space, from -1 to 1, and its depth.
    at: vec3<f32>,
    /// Halves, in pixels: to where it is cut off along its longer side, and
    /// along the other.
    longer: u32,
    shorter: u32,
    colour: vec2<u32>,
}

/// How many standard deviations of it are drawn, as `draw.wgsl` has it too.
const REACH: f32 = 3.0;
/// What is added to its variance, in square pixels, so that one which is thinner
/// than a pixel isn't missed.
const BLUR: f32 = 0.3;
/// The longest that one may be from its middle, in pixels. Longer ones would
/// fit no half.
const LONGEST: f32 = 8192.0;
/// How far outside the picture one is still laid out as it would be there, as a
/// share of the picture. Beside the camera there is no end to how long one gets.
const BESIDE: f32 = 1.2;

@group(0) @binding(0) var<uniform> eye: View;
@group(0) @binding(1) var<storage, read> splats: array<array<u32, 8>>;
@group(0) @binding(2) var<storage, read> harmonics: array<u32>;
@group(0) @binding(3) var<storage, read_write> shown: array<Shown>;
@group(0) @binding(4) var<storage, read_write> order: array<vec2<u32>>;

fn splat(index: u32) -> Splat {
    let words = splats[index];
    return Splat(
        bitcast<vec3<f32>>(vec3(words[0], words[1], words[2])),
        vec2(words[3], words[4]),
        vec2(words[5], words[6]),
        words[7],
    );
}

/// The nth number of the Gaussian at `index`, three to a harmonic.
fn harmonic(index: u32, nth: u32) -> vec3<f32> {
    let words = (numbers() + 1u) / 2u;
    var found: vec3<f32>;
    for (var n = 0u; n < 3u; n++) {
        let at = nth * 3u + n;
        found[n] = unpack2x16float(harmonics[index * words + at / 2u])[at % 2u];
    }
    return found;
}

fn numbers() -> u32 {
    return ((eye.degree + 1u) * (eye.degree + 1u) - 1u) * 3u;
}

/// What it adds to its colour, seen along `d`.
fn towards(index: u32, d: vec3<f32>) -> vec3<f32> {
    var sum = vec3(0.0);
    if eye.degree >= 1u {
        sum += harmonic(index, 0u) * (-0.4886025 * d.y);
        sum += harmonic(index, 1u) * (0.4886025 * d.z);
        sum += harmonic(index, 2u) * (-0.4886025 * d.x);
    }
    if eye.degree >= 2u {
        sum += harmonic(index, 3u) * (1.0925484 * d.x * d.y);
        sum += harmonic(index, 4u) * (-1.0925484 * d.y * d.z);
        sum += harmonic(index, 5u) * (0.3153916 * (3.0 * d.z * d.z - 1.0));
        sum += harmonic(index, 6u) * (-1.0925484 * d.x * d.z);
        sum += harmonic(index, 7u) * (0.5462742 * (d.x * d.x - d.y * d.y));
    }
    if eye.degree >= 3u {
        let x2 = d.x * d.x;
        let y2 = d.y * d.y;
        let z2 = d.z * d.z;
        sum += harmonic(index, 8u) * (-0.5900436 * d.y * (3.0 * x2 - y2));
        sum += harmonic(index, 9u) * (2.8906114 * d.x * d.y * d.z);
        sum += harmonic(index, 10u) * (-0.4570458 * d.y * (5.0 * z2 - 1.0));
        sum += harmonic(index, 11u) * (0.3731764 * d.z * (5.0 * z2 - 3.0));
        sum += harmonic(index, 12u) * (-0.4570458 * d.x * (5.0 * z2 - 1.0));
        sum += harmonic(index, 13u) * (1.4453057 * d.z * (x2 - y2));
        sum += harmonic(index, 14u) * (-0.5900436 * d.x * (x2 - 3.0 * y2));
    }
    return sum;
}

fn turned(q: vec4<f32>) -> mat3x3<f32> {
    let x = q.x;
    let y = q.y;
    let z = q.z;
    let w = q.w;
    return mat3x3(
        vec3(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)),
    );
}

@compute @workgroup_size(256)
fn project(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= eye.length {
        return;
    }
    // Last, and nothing of it is drawn.
    order[index] = vec2(0xffffffffu, index);
    shown[index] = Shown(vec3(0.0), 0u, 0u, vec2(0u));

    let splat = splat(index);
    let at = (eye.to_eye * vec4(splat.at, 1.0)).xyz;
    let away = -at.z;
    if away < eye.near || away > eye.far {
        return;
    }
    let first = unpack2x16float(splat.scale.x);
    let second = unpack2x16float(splat.scale.y);
    let yz = unpack2x16snorm(splat.turn);
    let xyz = vec3(second.y, yz);
    let turn = turned(vec4(xyz, sqrt(max(0.0, 1.0 - dot(xyz, xyz)))));
    let scale = exp(vec3(first, second.x));
    let view = mat3x3(eye.to_eye[0].xyz, eye.to_eye[1].xyz, eye.to_eye[2].xyz);
    let sides = view * turn * mat3x3(
        vec3(scale.x, 0.0, 0.0),
        vec3(0.0, scale.y, 0.0),
        vec3(0.0, 0.0, scale.z),
    );
    // How the picture changes with where it is.
    let share = eye.focal / away;
    let edge = eye.size / (2.0 * eye.focal) * BESIDE;
    let aside = clamp(at.xy / away, -edge, edge);
    let right = transpose(sides) * vec3(share, 0.0, share * aside.x);
    let up = transpose(sides) * vec3(0.0, share, share * aside.y);
    let xx = dot(right, right) + BLUR;
    let xy = dot(right, up);
    let yy = dot(up, up) + BLUR;
    let middle = (xx + yy) / 2.0;
    let spread = length(vec2((xx - yy) / 2.0, xy));
    let long = min(sqrt(middle + spread), LONGEST / REACH);
    let short = min(sqrt(max(middle - spread, 0.0)), LONGEST / REACH);
    var along = select(vec2(xy, middle + spread - xx), vec2(middle + spread - yy, xy), xx >= yy);
    along = select(vec2(1.0, 0.0), normalize(along), dot(along, along) > 1e-12);

    let centre = at.xy * share;
    let reach = REACH * long;
    if any(abs(centre) - reach > eye.size / 2.0) {
        return;
    }
    let direction = normalize(splat.at - eye.at);
    let red_green = unpack2x16float(splat.colour.x);
    let blue_opacity = unpack2x16float(splat.colour.y);
    let colour = vec3(red_green, blue_opacity.x) + towards(index, direction);
    let depth = eye.far * (away - eye.near) / (away * (eye.far - eye.near));
    shown[index] = Shown(
        vec3(centre * 2.0 / eye.size, depth),
        pack2x16float(along * reach),
        pack2x16float(vec2(-along.y, along.x) * REACH * short),
        vec2(
            pack2x16float(max(colour.xy, vec2(0.0))),
            pack2x16float(vec2(max(colour.z, 0.0), blue_opacity.y)),
        ),
    );
    // The farthest first.
    order[index].x = ~bitcast<u32>(length(at));
}
