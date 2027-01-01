// What of something is seen among splats, which are drawn before it.

/// How much of what is so far `ahead` at a pixel isn't covered by splats that are
/// nearer. `layer` and `layer_ahead` are what they came to be.
fn seen_among_splats(
    layer: texture_2d<f32>,
    layer_ahead: texture_2d<f32>,
    pixel: vec2<i32>,
    ahead: f32,
) -> f32 {
    let covers = textureLoad(layer, pixel, 0).a;
    // On average, each by as much as is seen of it.
    let splats_ahead = textureLoad(layer_ahead, pixel, 0).r;
    return select(1.0, 1.0 - covers, splats_ahead < ahead * covers);
}
