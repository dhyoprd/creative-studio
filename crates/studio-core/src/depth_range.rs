//! How a depth map is written, whoever makes it, so that one of a Set and one of a
//! picture are the same to whatever takes them.

/// From the farthest to the nearest of what a depth map shows. Depths here grow the
/// nearer something is, and have no unit: one over the distance, or what a Model
/// says instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DepthRange {
    farthest: f32,
    nearest: f32,
}

impl DepthRange {
    /// That of `depths`, or `None` if any isn't a finite number, or there are none.
    pub fn of(depths: &[f32]) -> Option<DepthRange> {
        if depths.is_empty() {
            return None;
        }
        let (mut farthest, mut nearest) = (f32::INFINITY, f32::NEG_INFINITY);
        for &depth in depths {
            if !depth.is_finite() {
                return None;
            }
            farthest = farthest.min(depth);
            nearest = nearest.max(depth);
        }
        (nearest - farthest)
            .is_finite()
            .then_some(DepthRange { farthest, nearest })
    }

    /// This one and `other`, with all between them.
    pub fn with(&self, other: &DepthRange) -> DepthRange {
        DepthRange {
            farthest: self.farthest.min(other.farthest),
            nearest: self.nearest.max(other.nearest),
        }
    }

    /// `depths` as RGB greys: the nearest of the range is white and the
    /// farthest black. Black throughout if they are the same, as nothing is
    /// then nearer than the rest.
    pub fn greys(&self, depths: &[f32]) -> Vec<u8> {
        let range = self.nearest - self.farthest;
        let scale = if range > 0.0 { 255.0 / range } else { 0.0 };
        let grey = |depth: &f32| ((depth - self.farthest) * scale).round() as u8;
        depths.iter().flat_map(|depth| [grey(depth); 3]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn greys(depths: &[f32]) -> Option<Vec<u8>> {
        Some(DepthRange::of(depths)?.greys(depths))
    }

    #[test]
    fn nearer_is_brighter_from_black_to_white() {
        let (hill, tree, face) = (0.5, 1.5, 2.5);

        assert_eq!(
            greys(&[tree, hill, face]).unwrap(),
            [128, 128, 128, 0, 0, 0, 255, 255, 255]
        );
    }

    #[test]
    fn a_flat_wall_is_black_and_no_number_is_no_depth() {
        assert_eq!(greys(&[3.0, 3.0]).unwrap(), [0; 6]);
        assert_eq!(greys(&[1.0, f32::INFINITY]), None);
        assert_eq!(greys(&[1.0, f32::NAN]), None);
        assert_eq!(greys(&[f32::NAN]), None);
        assert_eq!(greys(&[]), None);
    }
}
