// What `project.wgsl` works out of a Gaussian and `draw.wgsl` and
// `map.wgsl` draw.

struct Shown {
    /// In clip space, from -1 to 1, and how many metres ahead of the eye.
    at: vec3<f32>,
    /// Halves, in pixels: to where it is cut off along its longer side, and
    /// along the other.
    longer: u32,
    shorter: u32,
    /// Halves: how much farther ahead it gets along both, by one standard deviation
    /// and as a share of how far it is.
    lean: u32,
    /// Halves: red and green, blue and opacity.
    colour: vec2<u32>,
}

/// How many standard deviations of it are drawn.
const REACH: f32 = 3.0;

