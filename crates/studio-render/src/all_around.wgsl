// Pictures of all directions, twice as wide as high. The middle of one is towards
// -z, and its right towards x.

const PI = 3.141592653589793;

// Where in one the light from `direction` is, which is of length 1.
fn place_of(direction: vec3<f32>) -> vec2<f32> {
    let around = atan2(direction.x, -direction.z) / (2.0 * PI);
    return vec2<f32>(0.5 + around, acos(clamp(direction.y, -1.0, 1.0)) / PI);
}

fn direction_at(place: vec2<f32>) -> vec3<f32> {
    let around = (place.x - 0.5) * 2.0 * PI;
    let down = place.y * PI;
    return vec3<f32>(sin(down) * sin(around), cos(down), -sin(down) * cos(around));
}

// How many of a surface's microscopic mirrors lean as far as that the cosine of it
// is `tilt` (GGX), for the square `alpha` of its roughness.
fn spread(alpha: f32, tilt: f32) -> f32 {
    let squared = alpha * alpha;
    let across = tilt * tilt * (squared - 1.0) + 1.0;
    return squared / (PI * across * across);
}
