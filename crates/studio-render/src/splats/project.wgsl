// What a pixel needs to know of each Gaussian of a splat, and how far away it is.

/// One part of a splat, and from where it is seen.
struct Part {
    /// From its own space to the eye's: x to the right, y up and z backward.
    to_eye: mat4x4<f32>,
    /// Where the eye is in its own space.
    eye: vec3<f32>,
    /// How many Gaussians of the picture come before its own.
    first: u32,
    /// How many pixels something as large as it is far away is across and up.
    focal: vec2<f32>,
    /// Half of the picture's size, in pixels.
    half: vec2<f32>,
    /// What the depth of something is, and how much that falls by one over how far
    /// ahead it is.
    depth: vec2<f32>,
    length: u32,
    degree: u32,
    /// Whether its colours are amounts of light.
    is_linear: u32,
}

struct Gaussian {
    at: vec3<f32>,
    colour: vec3<f32>,
    opacity: f32,
    scale: vec3<f32>,
    /// A quaternion of length 1.
    turn: vec4<f32>,
}

/// What is added to its variance, in square pixels, so that one which is thinner
/// than a pixel isn't missed.
const BLUR: f32 = 0.3;
/// The longest that one may be from its middle, in pixels. Longer ones would
/// fit no half.
const LONGEST: f32 = 8192.0;
/// How far outside the picture one is still laid out as it would be there, as a
/// share of the picture. Beside the camera there is no end to how long one gets.
const BESIDE: f32 = 1.2;
/// The brightest that one is, far beyond what is shown. What no half holds would
/// spoil a pixel for all that is mixed over it.
const BRIGHTEST: f32 = 64.0;
/// The most that one leans. What leans more comes close to the eye itself.
const STEEPEST: f32 = 0.25;
/// Of a key, which sorts the nearest last.
const NOT_SEEN: u32 = 0xffffffffu;

@group(0) @binding(0) var<uniform> part: Part;
@group(0) @binding(1) var<storage, read> gaussians: array<array<u32, 8>>;
@group(0) @binding(2) var<storage, read> harmonics: array<u32>;
@group(0) @binding(3) var<storage, read_write> shown: array<Shown>;
@group(0) @binding(4) var<storage, read_write> order: array<vec2<u32>>;

/// As `packed` in `mod.rs` packs it.
fn gaussian(index: u32) -> Gaussian {
    let words = gaussians[index];
    let blue_opacity = unpack2x16float(words[4]);
    let third = unpack2x16float(words[6]).x;
    return Gaussian(
        bitcast<vec3<f32>>(vec3(words[0], words[1], words[2])),
        vec3(unpack2x16float(words[3]), blue_opacity.x),
        blue_opacity.y,
        exp(vec3(unpack2x16float(words[5]), third)),
        turn(words[6] >> 16u, words[7]),
    );
}

/// Its largest part is what the others leave of 1.
fn turn(low: u32, high: u32) -> vec4<f32> {
    let parts = vec3(low, high, high >> 16u) & vec3(0x7fffu);
    let others = (vec3<f32>(parts) - 16383.0) / 16383.0 * sqrt(0.5);
    let largest = sqrt(max(0.0, 1.0 - dot(others, others)));
    switch (low >> 15u) | (((high >> 15u) & 1u) << 1u) {
        case 0u: {
            return vec4(largest, others);
        }
        case 1u: {
            return vec4(others.x, largest, others.yz);
        }
        case 2u: {
            return vec4(others.xy, largest, others.z);
        }
        default: {
            return vec4(others, largest);
        }
    }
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
    return ((part.degree + 1u) * (part.degree + 1u) - 1u) * 3u;
}

/// What it adds to its colour, seen along `d`.
fn towards(index: u32, d: vec3<f32>) -> vec3<f32> {
    var sum = vec3(0.0);
    if part.degree >= 1u {
        sum += harmonic(index, 0u) * (-0.4886025 * d.y);
        sum += harmonic(index, 1u) * (0.4886025 * d.z);
        sum += harmonic(index, 2u) * (-0.4886025 * d.x);
    }
    if part.degree >= 2u {
        sum += harmonic(index, 3u) * (1.0925484 * d.x * d.y);
        sum += harmonic(index, 4u) * (-1.0925484 * d.y * d.z);
        sum += harmonic(index, 5u) * (0.3153916 * (3.0 * d.z * d.z - 1.0));
        sum += harmonic(index, 6u) * (-1.0925484 * d.x * d.z);
        sum += harmonic(index, 7u) * (0.5462742 * (d.x * d.x - d.y * d.y));
    }
    if part.degree >= 3u {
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

/// As sRGB encodes `light`.
fn encoded(light: vec3<f32>) -> vec3<f32> {
    let high = 1.055 * pow(light, vec3(1.0 / 2.4)) - 0.055;
    return select(high, light * 12.92, light <= vec3(0.0031308));
}

@compute @workgroup_size(256)
fn project(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= part.length {
        return;
    }
    let index = part.first + id.x;
    // Last, and nothing of it is drawn.
    order[index] = vec2(NOT_SEEN, index);
    shown[index] = Shown(vec3(0.0, 0.0, 1.0), 0u, 0u, 0u, vec2(0u));

    let gaussian = gaussian(id.x);
    let at = (part.to_eye * vec4(gaussian.at, 1.0)).xyz;
    let ahead = -at.z;
    let depth = part.depth.x - part.depth.y / ahead;
    if ahead <= 0.0 || depth < 0.0 || depth > 1.0 {
        return;
    }
    let to_eye = mat3x3(part.to_eye[0].xyz, part.to_eye[1].xyz, part.to_eye[2].xyz);
    let sides = to_eye * turned(gaussian.turn) * mat3x3(
        vec3(gaussian.scale.x, 0.0, 0.0),
        vec3(0.0, gaussian.scale.y, 0.0),
        vec3(0.0, 0.0, gaussian.scale.z),
    );
    // How the picture changes with where it is.
    let share = part.focal / ahead;
    let edge = part.half / part.focal * BESIDE;
    let aside = clamp(at.xy / ahead, -edge, edge);
    let right = transpose(sides) * vec3(share.x, 0.0, share.x * aside.x);
    let up = transpose(sides) * vec3(0.0, share.y, share.y * aside.y);
    let xx = dot(right, right) + BLUR;
    let xy = dot(right, up);
    let yy = dot(up, up) + BLUR;
    let middle = (xx + yy) / 2.0;
    let spread = length(vec2((xx - yy) / 2.0, xy));
    let long = min(sqrt(middle + spread), LONGEST / REACH);
    let short = min(sqrt(max(middle - spread, 0.0)), LONGEST / REACH);
    var along = select(vec2(xy, middle + spread - xx), vec2(middle + spread - yy, xy), xx >= yy);
    along = select(vec2(1.0, 0.0), normalize(along), dot(along, along) > 1e-12);

    let across = vec2(-along.y, along.x);
    // On average, all of it that is at one place of the picture is so far ahead.
    let farther = transpose(sides) * vec3(0.0, 0.0, -1.0);
    var lean = vec2(
        dot(farther, along.x * right + along.y * up) / (middle + spread) * long,
        dot(farther, across.x * right + across.y * up) / max(middle - spread, BLUR) * short,
    ) / ahead;
    lean *= min(1.0, STEEPEST / max(length(lean), 1e-6));

    let centre = at.xy * share;
    let reach = REACH * long;
    if any(abs(centre) - reach > part.half) {
        return;
    }
    let direction = normalize(gaussian.at - part.eye);
    let sum = gaussian.colour + towards(id.x, direction);
    var colour = clamp(sum, vec3(0.0), vec3(BRIGHTEST));
    if part.is_linear != 0u {
        colour = encoded(colour);
    }
    shown[index] = Shown(
        vec3(centre / part.half, ahead),
        pack2x16float(along * reach),
        pack2x16float(across * REACH * short),
        pack2x16float(lean),
        vec2(pack2x16float(colour.xy), pack2x16float(vec2(colour.z, gaussian.opacity))),
    );
    // The farthest first.
    order[index].x = ~bitcast<u32>(length(at));
}
