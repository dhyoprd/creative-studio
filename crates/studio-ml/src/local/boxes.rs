//! The boxes a detector draws around what it finds, of which it draws several
//! around each thing.

/// Something a detector found, in pixels.
pub(super) struct Found<T> {
    pub score: f32,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// What else it says of it.
    pub with: T,
}

impl<T> Found<T> {
    /// One in a box around `centre` that is `size` large, both x before y.
    pub fn around(centre: [f32; 2], size: [f32; 2], score: f32, with: T) -> Found<T> {
        let half = size.map(|side| side / 2.0);
        Found {
            score,
            left: centre[0] - half[0],
            top: centre[1] - half[1],
            right: centre[0] + half[0],
            bottom: centre[1] + half[1],
            with,
        }
    }

    /// Whether any of it is in a picture of `width` × `height`.
    pub fn is_in(&self, width: f32, height: f32) -> bool {
        self.right > 0.0 && self.bottom > 0.0 && self.left < width && self.top < height
    }

    fn area(&self) -> f32 {
        (self.right - self.left) * (self.bottom - self.top)
    }

    /// How much this and `other` share, of all they cover together.
    fn overlap(&self, other: &Found<T>) -> f32 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        let shared = width.max(0.0) * height.max(0.0);
        shared / (self.area() + other.area() - shared)
    }
}

/// The surest of `found` first, without those that are most likely a surer one
/// again: the two share more than `most` of all they cover together.
pub(super) fn distinct<T>(mut found: Vec<Found<T>>, most: f32) -> Vec<Found<T>> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Found<T>> = Vec::new();
    for candidate in found {
        if kept.iter().all(|other| other.overlap(&candidate) <= most) {
            kept.push(candidate);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_boxes_that_share_much_only_the_surest_is_kept() {
        let square = |score, left: f32| Found::around([left + 5.0, 5.0], [10.0, 10.0], score, ());

        // The second shares a third of what it and the first cover, the third
        // a quarter.
        let found = distinct(
            vec![square(0.7, 5.0), square(0.9, 0.0), square(0.8, 6.0)],
            0.3,
        );

        let scores: Vec<_> = found.iter().map(|found| found.score).collect();
        assert_eq!(scores, [0.9, 0.8]);
    }

    #[test]
    fn what_is_beyond_the_edge_is_not_in_the_picture() {
        let at = |x, y| Found::around([x, y], [10.0, 10.0], 0.9, ()).is_in(100.0, 50.0);

        assert!(at(-4.0, 20.0) && at(104.0, 54.0));
        assert!(!at(-5.0, 20.0) && !at(20.0, 55.0));
    }
}
