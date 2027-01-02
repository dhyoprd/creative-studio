// Splats in maps, where every pixel is of one thing only. Splats cover a pixel where
// all their Gaussians before the meshes together are more than half opaque. The one
// with which they come to be that is what is seen there.
//
// How much light comes through Gaussians one behind the other is a product, and its
// logarithm a sum. So they needn't be sorted: how much there is up to some distance
// is added up in any order, and where that is enough is looked for by halves.

/// What is left of the light where something is half opaque, as its logarithm has it.
const ENOUGH: f32 = 0.6931472;
/// The least that is left behind one Gaussian, so that there is a logarithm.
const LEAST: f32 = 1e-6;
/// By how much farther than anything there may be is looked, as logarithms are rounded.
const ROUNDED: f32 = 1.0005;
/// How exact a number is that is worked out twice.
const SAME: f32 = 1.000001;

struct Corner {
    @builtin(position) at: vec4<f32>,
    /// In standard deviations.
    @location(0) from_middle: vec2<f32>,
    @location(1) @interpolate(flat) opacity: f32,
    @location(2) @interpolate(flat) near: f32,
    @location(3) @interpolate(flat) lean: vec2<f32>,
    @location(4) @interpolate(flat) nth: u32,
}

@vertex
fn corner(@builtin(vertex_index) vertex: u32, @builtin(instance_index) nth: u32) -> Corner {
    let gaussian = shown[nth];
    let side = corner_of(vertex);
    return Corner(
        place_of(gaussian, side),
        side * REACH,
        unpack2x16float(gaussian.colour.y).y,
        1.0 / gaussian.at.z,
        unpack2x16float(gaussian.lean),
        nth,
    );
}

/// How near a Gaussian is that is `near` in its middle and leans so, one over metres.
/// That of something flat changes evenly over the picture.
fn leaning(near: f32, lean: vec2<f32>, from_middle: vec2<f32>) -> f32 {
    return clamp(near * (1.0 - dot(lean, from_middle)), 1.0 / eye.reach.y, 1.0 / eye.reach.x);
}

/// How much of a pixel a Gaussian covers.
fn covers(corner: Corner) -> f32 {
    let from_middle = dot(corner.from_middle, corner.from_middle);
    return select(0.0, corner.opacity * exp(-0.5 * from_middle), from_middle <= REACH * REACH);
}

/// What it adds to the sum.
fn takes(corner: Corner) -> vec4<f32> {
    return vec4(-log(max(1.0 - covers(corner), LEAST)), 0.0, 0.0, 0.0);
}

/// How near the meshes are, and 0 where none is.
@group(1) @binding(0) var meshes: texture_2d<f32>;
/// How far ahead it is enough, at least and at most, as the logarithms to base 2 of
/// metres. Where it nowhere is, the most is less than the least.
@group(1) @binding(1) var found: texture_2d<f32>;
@group(2) @binding(0) var sum: texture_2d<f32>;

const NOWHERE: vec4<f32> = vec4(1.0, 0.0, 0.0, 0.0);

fn is_somewhere(between: vec2<f32>) -> bool {
    return between.x < between.y;
}

/// How near `corner` is, or 0 if it is behind a mesh there.
fn near_before_meshes(corner: Corner) -> f32 {
    let near = leaning(corner.near, corner.lean, corner.from_middle);
    return select(0.0, near, near >= textureLoad(meshes, vec2<i32>(corner.at.xy), 0).x);
}

/// Of all Gaussians that are before the meshes.
@fragment
fn add(corner: Corner) -> @location(0) vec4<f32> {
    if near_before_meshes(corner) <= 0.0 {
        discard;
    }
    return takes(corner);
}

/// Where to look for it.
@fragment
fn begin(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    if textureLoad(sum, pixel, 0).x <= ENOUGH {
        return NOWHERE;
    }
    let farthest = 1.0 / max(textureLoad(meshes, pixel, 0).x, 1.0 / eye.reach.y);
    return vec4(log2(eye.reach.x / ROUNDED), log2(farthest * ROUNDED), 0.0, 0.0);
}

/// Of the Gaussians up to half-way between.
@fragment
fn add_nearer(corner: Corner) -> @location(0) vec4<f32> {
    let between = textureLoad(found, vec2<i32>(corner.at.xy), 0).xy;
    let middle = (between.x + between.y) / 2.0;
    if !is_somewhere(between) || near_before_meshes(corner) < exp2(-middle) {
        discard;
    }
    return takes(corner);
}

/// The half that it is in.
@fragment
fn halve(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    let between = textureLoad(found, pixel, 0).xy;
    if !is_somewhere(between) {
        return NOWHERE;
    }
    let middle = (between.x + between.y) / 2.0;
    if textureLoad(sum, pixel, 0).x > ENOUGH {
        return vec4(between.x, middle, 0.0, 0.0);
    }
    return vec4(middle, between.y, 0.0, 0.0);
}

struct Picked {
    /// Counted from 1 on, as 0 is none.
    @location(0) nth: u32,
    /// The farther it is, the less, so that the depth test keeps the farthest.
    @builtin(frag_depth) depth: f32,
}

/// The farthest Gaussian that is no farther than where it is enough made it so.
@fragment
fn pick(corner: Corner) -> Picked {
    let between = textureLoad(found, vec2<i32>(corner.at.xy), 0).xy;
    let near = near_before_meshes(corner);
    if !is_somewhere(between) || covers(corner) <= 0.0 || near * SAME < exp2(-between.y) {
        discard;
    }
    return Picked(corner.nth + 1u, near * eye.reach.x);
}

@group(1) @binding(0) var picked: texture_2d<u32>;

fn picked_at(pixel: vec2<i32>) -> u32 {
    return textureLoad(picked, pixel, 0).x;
}

/// One over how many metres ahead the splats are at `pixel`, or 0 where none covers it.
fn near_at(pixel: vec2<i32>) -> f32 {
    let nth = picked_at(pixel);
    if nth == 0u {
        return 0.0;
    }
    let gaussian = shown[nth - 1u];
    // Rows go down.
    let up = vec2(1.0, -1.0);
    let off = ((vec2<f32>(pixel) + 0.5) / eye.half - 1.0) * up - gaussian.at.xy;
    let sides = mat2x2(unpack2x16float(gaussian.longer), unpack2x16float(gaussian.shorter));
    let along = (off * eye.half) * sides / vec2(dot(sides[0], sides[0]), dot(sides[1], sides[1]));
    return leaning(1.0 / gaussian.at.z, unpack2x16float(gaussian.lean), along * REACH);
}

@fragment
fn nearness(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let near = near_at(vec2<i32>(at.xy));
    if near <= 0.0 {
        discard;
    }
    return vec4(near, 0.0, 0.0, 1.0);
}

/// How many pixels to each side of one say which way the splats face there, and the
/// most that is from one of them to the next.
const AROUND: i32 = 2;
const WIDEST: f32 = 32.0;
/// How many metres ahead to one aside is so steep that it is something else.
const CLIFF: f32 = 6.0;

/// How much nearer the splats get from pixel to pixel around `pixel`, where they are
/// `near`, by least squares. A Gaussian that is as thick as it is wide doesn't lean,
/// so it takes those beside it to tell: they are as far apart as it is wide.
/// `pixels` are as many as something takes that is as large as it is far away.
fn slope_at(pixel: vec2<i32>, near: f32, pixels: vec2<f32>) -> vec2<f32> {
    let size = vec2<i32>(textureDimensions(picked));
    let gaussian = shown[picked_at(pixel) - 1u];
    let wide = length(unpack2x16float(gaussian.shorter)) / REACH;
    let step = i32(clamp(round(wide), 1.0, WIDEST));
    var weights = 0.0;
    var mean_off = vec2(0.0);
    var mean_change = 0.0;
    // Of both directions with themselves and with each other, and with the change.
    var spread = vec3(0.0);
    var together = vec2(0.0);
    for (var y = -AROUND; y <= AROUND; y++) {
        for (var x = -AROUND; x <= AROUND; x++) {
            let there = pixel + vec2(x, y) * step;
            if any(there < vec2(0)) || any(there >= size) {
                continue;
            }
            let off = vec2(f32(x), f32(y));
            let near_there = near_at(there);
            let change = near_there - near;
            if near_there <= 0.0
                || abs(change) > near * CLIFF * length(off * f32(step) / pixels) {
                continue;
            }
            let weight = exp(-0.25 * dot(off, off));
            weights += weight;
            mean_off += weight * off;
            mean_change += weight * change;
            spread += weight * vec3(off.x * off.x, off.x * off.y, off.y * off.y);
            together += weight * off * change;
        }
    }
    mean_off /= weights;
    mean_change /= weights;
    spread = spread / weights
        - vec3(mean_off.x * mean_off.x, mean_off.x * mean_off.y, mean_off.y * mean_off.y);
    together = together / weights - mean_off * mean_change;
    let determinant = spread.x * spread.z - spread.y * spread.y;
    // Too little around it to tell.
    if determinant < 1e-3 {
        return vec2(0.0);
    }
    return vec2(
        spread.z * together.x - spread.y * together.y,
        spread.x * together.y - spread.y * together.x,
    ) / determinant / f32(step);
}

/// As `normals` of `mesh.wgsl`.
@fragment
fn normals(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    let near = near_at(pixel);
    if near <= 0.0 {
        discard;
    }
    // From pixels to metres aside, a metre ahead. Rows go down.
    let pixels = eye.half / eye.edge * vec2(1.0, -1.0);
    let slope = slope_at(pixel, near, pixels) * pixels;
    let seen_along = (at.xy - eye.half) / pixels;
    let normal = normalize(vec3(-slope, near - dot(slope, seen_along)));
    return vec4(normal * 0.5 + 0.5, 1.0);
}

struct Piece {
    color: vec3<f32>,
    /// The first Gaussian that isn't its own any more.
    end: u32,
}

/// The splats of the Set, in the order of their Gaussians.
@group(2) @binding(0) var<storage, read> pieces: array<Piece>;

@fragment
fn ids(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let nth = picked_at(vec2<i32>(at.xy));
    if nth == 0u {
        discard;
    }
    var piece = 0u;
    while piece + 1u < arrayLength(&pieces) && nth > pieces[piece].end {
        piece++;
    }
    return vec4(pieces[piece].color, 1.0);
}
