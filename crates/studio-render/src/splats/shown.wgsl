// What `project.wgsl` works out of a Gaussian and `draw.wgsl` and
// `map.wgsl` draw.

struct Shown {
    /// In clip space, from -1 to 1, and its depth.
    at: vec3<f32>,
    /// Halves, in pixels: to where it is cut off along its longer side, and
    /// along the other.
    longer: u32,
    shorter: u32,
    /// Halves: red and green, blue and opacity.
    colour: vec2<u32>,
}

/// How many standard deviations of it are drawn.
const REACH: f32 = 3.0;

