// Splats in maps, where every pixel is of one thing only. A splat covers a pixel
// where its Gaussians together are more than half opaque, and is as far ahead there as
// the one with which they come to be that.
//
// How much light comes through Gaussians one behind the other is a product, and its
// logarithm a sum. So they needn't be sorted: how much there is up to some distance
// is added up in any order, and where that is enough is looked for by halves.

struct Eye {
    /// Half of the picture's size, in pixels.
    half: vec2<f32>,
    /// What the depth of something is, and how much that falls by one over how far
    /// ahead it is.
    depth: vec2<f32>,
    /// How far from its middle the picture's edges are, a metre ahead.
    edge: vec2<f32>,
}

@group(0) @binding(0) var<uniform> eye: Eye;
@group(0) @binding(1) var<storage, read> shown: array<Shown>;

/// What is left of the light where something is half opaque, as its logarithm has it.
const ENOUGH: f32 = 0.6931472;
/// The least that is left behind one Gaussian, so that there is a logarithm.
const LEAST: f32 = 1e-6;
/// Between what it is looked for, in metres. That is as far as a camera sees.
const NEAREST: f32 = 0.05;
const FARTHEST: f32 = 10000.0;
/// By how much it may be farther ahead than a mesh that it isn't behind, as
/// depths are rounded.
const ROUNDED: f32 = 1.0005;

struct Corner {
    @builtin(position) at: vec4<f32>,
    /// In standard deviations.
    @location(0) from_middle: vec2<f32>,
    @location(1) @interpolate(flat) opacity: f32,
    /// In metres.
    @location(2) @interpolate(flat) ahead: f32,
}

@vertex
fn corner(@builtin(vertex_index) vertex: u32, @builtin(instance_index) nth: u32) -> Corner {
    let gaussian = shown[nth];
    let side = vec2(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - 1.0;
    let across = unpack2x16float(gaussian.longer) * side.x + unpack2x16float(gaussian.shorter) * side.y;
    var corner: Corner;
    corner.at = vec4(gaussian.at.xy + across / eye.half, gaussian.at.z, 1.0);
    corner.from_middle = side * REACH;
    corner.opacity = unpack2x16float(gaussian.colour.y).y;
    corner.ahead = eye.depth.y / (eye.depth.x - gaussian.at.z);
    return corner;
}

@vertex
fn all_of_it(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    return vec4(at, 0.0, 1.0);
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

/// Of all Gaussians that are before the meshes.
@fragment
fn add(corner: Corner) -> @location(0) vec4<f32> {
    return takes(corner);
}

/// How far ahead it is at least and at most, as the logarithms to base 2 of metres. At
/// most 0 and at least 1 is where no splat covers the pixel.
@group(1) @binding(0) var found: texture_2d<f32>;
@group(2) @binding(0) var sum: texture_2d<f32>;
@group(1) @binding(0) var meshes: texture_2d<f32>;

const NOWHERE: vec4<f32> = vec4(1.0, 0.0, 0.0, 0.0);

fn found_at(pixel: vec2<i32>) -> vec2<f32> {
    return textureLoad(found, pixel, 0).xy;
}

fn is_somewhere(between: vec2<f32>) -> bool {
    return between.x < between.y;
}

/// Where to look for it, by how near the meshes are.
@fragment
fn begin(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    if textureLoad(sum, pixel, 0).x <= ENOUGH {
        return NOWHERE;
    }
    let near = textureLoad(meshes, pixel, 0).x;
    let most = select(FARTHEST, min(ROUNDED / near, FARTHEST), near > 0.0);
    return vec4(log2(NEAREST), log2(most), 0.0, 0.0);
}

/// Of the Gaussians up to half-way between.
@fragment
fn add_nearer(corner: Corner) -> @location(0) vec4<f32> {
    let between = found_at(vec2<i32>(corner.at.xy));
    if !is_somewhere(between) || corner.ahead > exp2((between.x + between.y) / 2.0) {
        discard;
    }
    return takes(corner);
}

/// The half that it is in.
@fragment
fn halve(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    let between = found_at(pixel);
    if !is_somewhere(between) {
        return NOWHERE;
    }
    let middle = (between.x + between.y) / 2.0;
    if textureLoad(sum, pixel, 0).x > ENOUGH {
        return vec4(between.x, middle, 0.0, 0.0);
    }
    return vec4(middle, between.y, 0.0, 0.0);
}

/// One over how many metres ahead the splats are at `pixel`, or 0 where none covers it.
fn near_at(pixel: vec2<i32>) -> f32 {
    let between = found_at(pixel);
    return select(0.0, exp2(-between.y), is_somewhere(between));
}

@fragment
fn nearness(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let near = near_at(vec2<i32>(at.xy));
    if near <= 0.0 {
        discard;
    }
    return vec4(near, 0.0, 0.0, 1.0);
}

/// How many pixels around one say which way the splats face there.
const AROUND: i32 = 2;
/// What is nearer or farther than that by this share of it is something else.
const CLIFF: f32 = 0.05;

/// As `normals` of `mesh.wgsl`. How near something flat is changes evenly over the
/// picture, so this is how it does around the pixel, by least squares.
@fragment
fn normals(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(at.xy);
    let near = near_at(pixel);
    if near <= 0.0 {
        discard;
    }
    let size = vec2<i32>(textureDimensions(found));
    var count = 0.0;
    var aside = vec2(0.0);
    var more = 0.0;
    var squares = vec3(0.0);
    var both = vec2(0.0);
    for (var y = -AROUND; y <= AROUND; y++) {
        for (var x = -AROUND; x <= AROUND; x++) {
            let there = pixel + vec2(x, y);
            if any(there < vec2(0)) || any(there >= size) {
                continue;
            }
            let nearer = near_at(there) - near;
            if abs(nearer) > near * CLIFF {
                continue;
            }
            let off = vec2(f32(x), f32(y));
            let weight = 1.0 / (1.0 + dot(off, off));
            count += weight;
            aside += weight * off;
            more += weight * nearer;
            squares += weight * vec3(off.x * off.x, off.x * off.y, off.y * off.y);
            both += weight * off * nearer;
        }
    }
    aside /= count;
    more /= count;
    squares = squares / count - vec3(aside.x * aside.x, aside.x * aside.y, aside.y * aside.y);
    both = both / count - aside * more;
    let determinant = squares.x * squares.z - squares.y * squares.y;
    // Faced from the front, unless there is enough around it to tell.
    var slope = vec2(0.0);
    if determinant > 1e-4 {
        slope = vec2(
            squares.z * both.x - squares.y * both.y,
            squares.x * both.y - squares.y * both.x,
        ) / determinant;
    }
    // From pixels to metres aside, a metre ahead. Rows go down.
    let pixels = eye.half / eye.edge * vec2(1.0, -1.0);
    slope *= pixels;
    let seen_along = (at.xy - eye.half) / pixels;
    let normal = normalize(vec3(-slope, near - dot(slope, seen_along)));
    return vec4(normal * 0.5 + 0.5, 1.0);
}

/// Of the Set Piece whose Gaussians are drawn.
@group(2) @binding(0) var<uniform> id_color: vec4<f32>;
/// The least of a pixel that a Gaussian covers to be what makes it enough.
const SOME: f32 = 1e-3;
/// How exact the same number is that is worked out twice.
const SAME: f32 = 1.000001;

/// The farthest Gaussian that is no farther ahead than where it is enough is the one
/// that made it so. The depth test keeps that one.
@fragment
fn ids(corner: Corner) -> @location(0) vec4<f32> {
    let between = found_at(vec2<i32>(corner.at.xy));
    if !is_somewhere(between)
        || covers(corner) < SOME
        || corner.ahead > exp2(between.y) * SAME {
        discard;
    }
    return id_color;
}
