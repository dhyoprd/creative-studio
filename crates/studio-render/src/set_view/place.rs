//! Where a Set Piece stands, as the matrix that takes its Asset there.

use studio_core::{BoundingBox, MediaSpec, Millionths, ResolvedSetPiece, Transform};

use super::view::{Matrix, after};

/// From the own space of the Asset of `piece` to the world: its correction first,
/// then what the Set Piece says.
pub(super) fn placed(piece: &ResolvedSetPiece) -> Matrix {
    let correction = &piece.correction;
    let corrected = of(
        [Millionths::ZERO; 3],
        correction.rotation,
        [correction.scale; 3],
    );
    let Transform {
        position,
        rotation,
        scale,
    } = piece.piece.transform;
    after(&of(position, rotation, scale), &corrected)
}

/// The corners of the box that the Asset of `piece` is in, in its own space.
pub(super) fn bounds(piece: &ResolvedSetPiece) -> [[f64; 3]; 2] {
    let bounds = match &piece.media.spec {
        MediaSpec::Mesh(mesh) => mesh.bounds,
        MediaSpec::Splat(splat) => splat.bounds,
        // Nothing else stands in a Set.
        _ => return [[0.0; 3]; 2],
    };
    let BoundingBox { from, to } = bounds;
    [from, to].map(|corner| corner.map(Millionths::value))
}

/// Scales, then turns, then moves.
fn of(position: [Millionths; 3], rotation: [Millionths; 4], scale: [Millionths; 3]) -> Matrix {
    let quaternion = rotation.map(Millionths::value);
    let length = quaternion.iter().map(|x| x * x).sum::<f64>().sqrt();
    let [x, y, z, w] = quaternion.map(|part| part / length);
    let axes = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + z * w),
            2.0 * (x * z - y * w),
        ],
        [
            2.0 * (x * y - z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + x * w),
        ],
        [
            2.0 * (x * z + y * w),
            2.0 * (y * z - x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let [right, up, back] = [0, 1, 2].map(|axis| {
        let [x, y, z] = axes[axis].map(|part| part * scale[axis].value());
        [x, y, z, 0.0]
    });
    let [x, y, z] = position.map(Millionths::value);
    [right, up, back, [x, y, z, 1.0]]
}
