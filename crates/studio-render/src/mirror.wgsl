// What a surface of one roughness mirrors of a panorama when seen head-on, for
// each way that it faces.

struct Surface {
    roughness: f32,
    // Of what is made, in pixels.
    width: f32,
    height: f32,
    padding: f32,
}

@group(0) @binding(0) var<uniform> surface: Surface;
@group(0) @binding(1) var panorama: texture_2d<f32>;
@group(0) @binding(2) var all_around: sampler;

const SAMPLES = 96u;

@vertex
fn corner(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let at = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - 1.0;
    return vec4<f32>(at, 0.0, 1.0);
}

@fragment
fn mirror(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(panorama));
    let normal = direction_at(at.xy / vec2<f32>(surface.width, surface.height));
    if surface.roughness == 0.0 {
        let smaller = max(log2(size.x / surface.width), 0.0);
        return textureSampleLevel(panorama, all_around, place_of(normal), smaller);
    }
    let aside = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(normal.y) > 0.9);
    let right = normalize(cross(aside, normal));
    let up = cross(normal, right);
    let alpha = surface.roughness * surface.roughness;
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var i = 0u; i < SAMPLES; i++) {
        // Hammersley's points, which are spread more evenly than chance has them.
        let share = (f32(i) + 0.5) / f32(SAMPLES);
        let around = f32(reverseBits(i)) * 2.3283064365386963e-10 * 2.0 * PI;
        let tilt = sqrt((1.0 - share) / (1.0 + (alpha * alpha - 1.0) * share));
        let lean = sqrt(max(1.0 - tilt * tilt, 0.0));
        let leaning = vec3<f32>(lean * cos(around), lean * sin(around), tilt);
        // Mirrored by what leans so, in the surface's own axes.
        let towards = vec3<f32>(2.0 * tilt * leaning.xy, 2.0 * tilt * tilt - 1.0);
        if towards.z <= 0.0 {
            continue;
        }
        let direction = right * towards.x + up * towards.y + normal * towards.z;
        // As large a piece of the panorama as this point stands for.
        let stands_for = 4.0 / (f32(SAMPLES) * spread(alpha, tilt));
        let flat = max(sqrt(max(1.0 - direction.y * direction.y, 0.0)), 1.0 / size.y);
        let pixel = 2.0 * PI * PI / (size.x * size.y) * flat;
        let smaller = max(0.5 * log2(stands_for / pixel) + 0.5, 0.0);
        sum += textureSampleLevel(panorama, all_around, place_of(direction), smaller).rgb
            * towards.z;
        total += towards.z;
    }
    return vec4<f32>(sum / total, 1.0);
}
