// The meshes of a Set, shaded as glTF's metallic-roughness model says, in linear
// light.

struct Eye {
    // To clip space from the world's axes with the eye in their middle.
    to_clip: mat4x4<f32>,
    // Rows of the rotation from the world to the camera's own axes (right, up,
    // towards the camera).
    to_eye_x: vec4<f32>,
    to_eye_y: vec4<f32>,
    to_eye_z: vec4<f32>,
}

struct Material {
    color: vec4<f32>,
    emissive: vec3<f32>,
    // Where it is less solid than this there is a hole.
    holes: f32,
    metallic: f32,
    roughness: f32,
    bumps: f32,
    occlusion: f32,
    // 1 if it looks the same in any light, and 1 if nothing is seen through what
    // there is of it.
    unlit: u32,
    solid: u32,
    // How each picture is laid on: what the coordinates are multiplied by, row by
    // row, and then what is added and which of the two sets they are.
    turns: array<vec4<f32>, 5>,
    offsets: array<vec4<f32>, 5>,
}

@group(1) @binding(0) var<uniform> eye: Eye;

@group(2) @binding(0) var<uniform> material: Material;
@group(2) @binding(1) var color_picture: texture_2d<f32>;
@group(2) @binding(2) var color_sampler: sampler;
@group(2) @binding(3) var metallic_roughness_picture: texture_2d<f32>;
@group(2) @binding(4) var metallic_roughness_sampler: sampler;
@group(2) @binding(5) var bumps_picture: texture_2d<f32>;
@group(2) @binding(6) var bumps_sampler: sampler;
@group(2) @binding(7) var occlusion_picture: texture_2d<f32>;
@group(2) @binding(8) var occlusion_sampler: sampler;
@group(2) @binding(9) var emissive_picture: texture_2d<f32>;
@group(2) @binding(10) var emissive_sampler: sampler;

// What the splats in the picture came to be, for what is drawn after them.
@group(3) @binding(0) var layer: texture_2d<f32>;
@group(3) @binding(1) var layer_ahead: texture_2d<f32>;

struct Corner {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uvs: vec4<f32>,
    @location(4) color: vec4<f32>,
}

// Where the mesh stands, row by row, with the eye in the middle of the world,
// and its flat colour for the ID pass.
struct Place {
    @location(5) x: vec4<f32>,
    @location(6) y: vec4<f32>,
    @location(7) z: vec4<f32>,
    @location(8) id_color: vec4<f32>,
}

struct Drawn {
    @builtin(position) position: vec4<f32>,
    // From the eye.
    @location(0) at: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // And whether the place mirrors: -1, or else 1.
    @location(2) tangent: vec4<f32>,
    @location(3) uvs: vec4<f32>,
    @location(4) color: vec4<f32>,
    @location(5) @interpolate(flat) mirrors: f32,
    @location(6) ahead: f32,
    @location(7) @interpolate(flat) id_color: vec4<f32>,
}

@vertex
fn corner(in: Corner, place: Place) -> Drawn {
    let rows = mat3x3<f32>(place.x.xyz, place.y.xyz, place.z.xyz);
    let moved = vec3<f32>(place.x.w, place.y.w, place.z.w);
    let at = in.position * rows + moved;
    // The columns of the place, whose cross products turn a normal, however
    // unevenly it is scaled.
    let columns = transpose(rows);
    let size = dot(cross(columns[0], columns[1]), columns[2]);
    let mirrors = select(1.0, -1.0, size < 0.0);
    let normal = cross(columns[1], columns[2]) * in.normal.x
        + cross(columns[2], columns[0]) * in.normal.y
        + cross(columns[0], columns[1]) * in.normal.z;
    let position = eye.to_clip * vec4<f32>(at, 1.0);
    return Drawn(
        position,
        at,
        normal * mirrors,
        vec4<f32>(in.tangent.xyz * rows, in.tangent.w * mirrors),
        in.uvs,
        in.color,
        mirrors,
        position.w,
        place.id_color,
    );
}

// Where in picture `which` the surface is.
fn laid(which: u32, uvs: vec4<f32>) -> vec2<f32> {
    let offset = material.offsets[which];
    let uv = select(uvs.xy, uvs.zw, offset.z > 0.5);
    let turn = material.turns[which];
    return vec2<f32>(dot(turn.xy, uv), dot(turn.zw, uv)) + offset.xy;
}

// The normal with the bumps that the picture has there, for what is seen from its
// front.
fn bumped(in: Drawn) -> vec3<f32> {
    let normal = normalize(in.normal);
    if material.bumps == 0.0 {
        return normal;
    }
    let uv = laid(2u, in.uvs);
    let sampled = textureSample(bumps_picture, bumps_sampler, uv).xyz * 2.0 - 1.0;
    let bump = vec3<f32>(sampled.xy * material.bumps, sampled.z);
    // For a mesh that doesn't say along which way its pictures grow: how the
    // surface and the picture change from one pixel to the next.
    let at_x = dpdx(in.at);
    let at_y = dpdy(in.at);
    let uv_x = dpdx(uv);
    let uv_y = dpdy(uv);
    var right = in.tangent.xyz;
    var up = cross(normal, right) * in.tangent.w;
    // Nor does one that says it is along the normal.
    if dot(up, up) == 0.0 {
        let beside_x = cross(at_y, normal);
        let beside_y = cross(normal, at_x);
        // The picture's pixels run down the screen, and the back is seen mirrored.
        let way = sign(dot(at_x, beside_x));
        right = (beside_x * uv_x.x + beside_y * uv_y.x) * way;
        // Pictures grow downwards, and bumps upwards.
        up = (beside_x * uv_x.y + beside_y * uv_y.y) * -way;
        let largest = max(dot(right, right), dot(up, up));
        if largest == 0.0 {
            return normal;
        }
        let share = inverseSqrt(largest);
        return normalize(right * share * bump.x + up * share * bump.y + normal * bump.z);
    }
    return normalize(normalize(right) * bump.x + normalize(up) * bump.y + normal * bump.z);
}

// How much of light from all sides a surface mirrors, as a share of what it
// mirrors seen head-on and a share of white: Karis' fit, without a table.
fn mirrored_share(roughness: f32, facing: f32) -> vec2<f32> {
    let r = roughness * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a = min(r.x * r.x, exp2(-9.28 * facing)) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a + r.zw;
}

// What gives back light, at one point.
struct Surface {
    color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    // What it mirrors when it is seen head-on.
    head_on: vec3<f32>,
    // Where it is from the eye, which way it faces, and the way back to the eye.
    at: vec3<f32>,
    normal: vec3<f32>,
    away: vec3<f32>,
}

// What a surface gives back of the light around it: `irradiance` from the side it
// faces, and `mirrored` from where it mirrors. None is lost, however often it
// bounces about in the roughness (Fdez-Aguera 2019).
fn lit_around(surface: Surface, irradiance: vec3<f32>, mirrored: vec3<f32>) -> vec3<f32> {
    let head_on = surface.head_on;
    let facing = clamp(dot(surface.normal, surface.away), 0.0, 1.0);
    let share = mirrored_share(surface.roughness, facing);
    let once = head_on * share.x + share.y;
    let lost = 1.0 - (share.x + share.y);
    let average = head_on + (1.0 - head_on) / 21.0;
    let again = once * average / (1.0 - lost * average) * lost;
    let spread = surface.color * (1.0 - surface.metallic) * (1.0 - once - again);
    return once * mirrored + (again + spread) * irradiance;
}

// What a surface gives back of one light.
fn lit_by(light: Light, surface: Surface) -> vec3<f32> {
    let normal = surface.normal;
    let away = surface.away;
    let from_light = surface.at - light.position;
    let squared = max(dot(from_light, from_light), 1e-8);
    let along = select(light.direction, from_light * inverseSqrt(squared), light.is_somewhere > 0.5);
    let nearness = select(1.0, 1.0 / squared, light.is_somewhere > 0.5);
    let towards = -along;
    let falls = dot(normal, towards);
    let seen = max(dot(normal, away), 1e-4);
    if falls <= 0.0 {
        return vec3<f32>(0.0);
    }
    let cone = clamp(dot(along, light.direction) * light.fades + light.fades_from, 0.0, 1.0);
    // A perfect mirror would show a light that has no size as nothing at all.
    let alpha = max(surface.roughness * surface.roughness, 0.002);
    let between = normalize(towards + away);
    let head_on = surface.head_on;
    let slant = 1.0 - clamp(dot(away, between), 0.0, 1.0);
    let share = head_on + (1.0 - head_on) * pow(slant, 5.0);
    let square = alpha * alpha;
    let hidden = falls * sqrt(seen * seen * (1.0 - square) + square)
        + seen * sqrt(falls * falls * (1.0 - square) + square);
    let mirrors = share * spread(alpha, clamp(dot(normal, between), 0.0, 1.0)) * 0.5 / hidden;
    let scatters = (1.0 - share) * surface.color * (1.0 - surface.metallic) / PI;
    return (mirrors + scatters) * falls * light.color * nearness * cone * cone;
}

@fragment
fn paint(in: Drawn, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    return shaded(in, is_front);
}

@fragment
fn paint_among_splats(
    in: Drawn,
    @builtin(front_facing) is_front: bool,
) -> @location(0) vec4<f32> {
    let seen = seen_among_splats(layer, layer_ahead, vec2<i32>(in.position.xy), in.ahead);
    return shaded(in, is_front) * vec4<f32>(1.0, 1.0, 1.0, seen);
}

// Whether a surface covers a pixel of a hard-edge map: opaque, past its mask
// cutoff, or more than half solid if blended.
fn covers_map(in: Drawn) -> bool {
    let alpha = colored(in).a;
    return !(alpha < material.holes || (material.solid == 0u && alpha <= 0.5));
}

// How near the surface is that covers a pixel: one over how many metres ahead of the
// eye. One that is seen through covers it if it is more than half solid there.
@fragment
fn nearness(in: Drawn) -> @location(0) f32 {
    if !covers_map(in) {
        discard;
    }
    return 1.0 / in.ahead;
}

// Surface normal as seen by the camera: red to the right (+X), green up (+Y),
// blue towards the camera (+Z), mapped from [-1, 1] to [0, 1].
@fragment
fn normals(in: Drawn, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    let bumpy = bumped(in);
    if !covers_map(in) {
        discard;
    }
    let side = select(-1.0, 1.0, is_front == (in.mirrors > 0.0));
    let world_n = normalize(bumpy * side);
    let cam_n = normalize(vec3<f32>(
        dot(eye.to_eye_x.xyz, world_n),
        dot(eye.to_eye_y.xyz, world_n),
        dot(eye.to_eye_z.xyz, world_n),
    ));
    return vec4<f32>(cam_n * 0.5 + 0.5, 1.0);
}

// Flat colour per Set Piece with hard edges.
@fragment
fn ids(in: Drawn) -> @location(0) vec4<f32> {
    if !covers_map(in) {
        discard;
    }
    return vec4<f32>(in.id_color.rgb, 1.0);
}

fn colored(in: Drawn) -> vec4<f32> {
    let covered = textureSample(color_picture, color_sampler, laid(0u, in.uvs));
    return material.color * in.color * covered;
}

// Linear light, and how solid it is.
fn shaded(in: Drawn, is_front: bool) -> vec4<f32> {
    let color = colored(in);
    let metallic_roughness =
        textureSample(metallic_roughness_picture, metallic_roughness_sampler, laid(1u, in.uvs));
    let hollow = textureSample(occlusion_picture, occlusion_sampler, laid(3u, in.uvs)).r;
    let emitted = textureSample(emissive_picture, emissive_sampler, laid(4u, in.uvs)).rgb;
    let bumpy = bumped(in);
    if color.a < material.holes {
        discard;
    }
    let alpha = select(clamp(color.a, 0.0, 1.0), 1.0, material.solid != 0u);
    if material.unlit != 0u {
        return vec4<f32>(color.rgb, alpha);
    }
    // A mirror turns front and back.
    let side = select(-1.0, 1.0, is_front == (in.mirrors > 0.0));
    let normal = bumpy * side;
    let away = -normalize(in.at);
    let metallic = clamp(material.metallic * metallic_roughness.b, 0.0, 1.0);
    let roughness = clamp(material.roughness * metallic_roughness.g, 0.0, 1.0);
    let fallen = light_fallen(normal);
    let mirrors = light_mirrored(reflect(-away, normal), roughness);
    let head_on = mix(vec3<f32>(0.04), color.rgb, metallic);
    let surface = Surface(color.rgb, metallic, roughness, head_on, in.at, normal, away);
    let around = lit_around(surface, fallen, mirrors);
    var light = around * mix(1.0, hollow, material.occlusion) + material.emissive * emitted;
    for (var i = 0u; i < u32(surroundings.lights); i++) {
        light += lit_by(lights[i], surface);
    }
    return vec4<f32>(min(light, vec3<f32>(BRIGHTEST)), alpha);
}
