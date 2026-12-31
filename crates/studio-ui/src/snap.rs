//! Where a dragged time lands: on the Edit Rate's frames, or on something else
//! when it comes near, such as the playhead, a Clip's edge or a camera's key. Times under the pointer are
//! inexact; what they snap to is exact.

use studio_core::{EditRate, Rational, SoundFormat};

/// What a drag lands on when nothing else is near.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Grid {
    Frames(EditRate),
    /// The samples of the project's sound, which is as good as no grid.
    Samples,
}

impl Grid {
    /// The time on it nearest `at` seconds.
    pub(crate) fn nearest(self, at: f64) -> Option<Rational> {
        match self {
            Grid::Frames(rate) => frame(at, rate),
            Grid::Samples => {
                let rate = SoundFormat::PROJECT.sample_rate;
                Rational::new((at * f64::from(rate)).round() as i64, rate).ok()
            }
        }
    }
}

/// The frames and times a drag catches on.
pub(crate) struct Snapping {
    pub(crate) grid: Grid,
    /// One that is off the grid is still landed on exactly.
    pub(crate) targets: Vec<Rational>,
    /// How near, in seconds, a target catches.
    pub(crate) reach: f64,
}

/// `time` in seconds, near enough to draw it or compare a pointer with it.
pub(crate) fn seconds(time: Rational) -> f64 {
    time.num() as f64 / f64::from(time.den())
}

/// How long a frame is, in seconds.
pub(crate) fn frame_length(rate: EditRate) -> f64 {
    f64::from(rate.den()) / f64::from(rate.num())
}

/// The frame boundary nearest `at` seconds.
pub(crate) fn frame(at: f64, rate: EditRate) -> Option<Rational> {
    let frames = (at * f64::from(rate.num()) / f64::from(rate.den())).round();
    let num = (frames as i64).checked_mul(i64::from(rate.den()))?;
    Rational::new(num, rate.num()).ok()
}

impl Snapping {
    /// Where an edge dragged to `at` seconds lands.
    pub(crate) fn edge(&self, at: f64) -> Option<Rational> {
        let caught = self
            .targets
            .iter()
            .map(|&target| ((seconds(target) - at).abs(), target))
            .filter(|&(away, _)| away <= self.reach)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match caught {
            Some((_, target)) => Some(target),
            None => self.grid.nearest(at),
        }
    }

    /// Where a stretch `length` long, dragged to start at `at` seconds, lands:
    /// whichever of its ends comes nearest a target catches, or else it
    /// starts on the grid. Never before 0.
    pub(crate) fn start(&self, at: f64, length: Rational) -> Option<Rational> {
        let long = seconds(length);
        let starts = self.targets.iter().flat_map(|&target| {
            let by_start = ((seconds(target) - at).abs(), Some(target));
            let by_end = (
                (seconds(target) - at - long).abs(),
                target.checked_sub(length),
            );
            [by_start, by_end]
        });
        let caught = starts
            .filter_map(|(away, start)| Some((away, start?)))
            .filter(|&(away, start)| away <= self.reach && start >= Rational::ZERO)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match caught {
            Some((_, start)) => Some(start),
            None => Some(self.grid.nearest(at)?.max(Rational::ZERO)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    fn snapping(targets: &[Rational]) -> Snapping {
        Snapping {
            grid: Grid::Frames(EditRate::new(24, 1).unwrap()),
            targets: targets.to_vec(),
            reach: 0.1,
        }
    }

    #[test]
    fn an_edge_lands_on_the_nearest_frame() {
        let snapping = snapping(&[]);
        assert_eq!(snapping.edge(1.01), Some(r(1, 1)));
        assert_eq!(snapping.edge(1.03), Some(r(25, 24)));
        assert_eq!(snapping.edge(-0.5), Some(r(-1, 2)));
    }

    #[test]
    fn without_frames_an_edge_lands_on_the_nearest_sample() {
        let snapping = Snapping {
            grid: Grid::Samples,
            targets: Vec::new(),
            reach: 0.0,
        };
        assert_eq!(snapping.edge(1.01), Some(r(48_480, 48_000)));
    }

    #[test]
    fn an_edge_near_a_target_lands_exactly_on_it_even_between_frames() {
        let off_grid = r(541, 500);
        let snapping = snapping(&[off_grid, r(3, 1)]);
        assert_eq!(snapping.edge(1.15), Some(off_grid));
        assert_eq!(snapping.edge(2.95), Some(r(3, 1)));
        assert_eq!(snapping.edge(1.5), Some(r(3, 2)));
    }

    #[test]
    fn either_end_of_a_moved_stretch_catches_and_the_nearer_wins() {
        let snapping = snapping(&[r(2, 1), r(5, 1)]);
        assert_eq!(snapping.start(2.05, r(1, 1)), Some(r(2, 1)));
        assert_eq!(snapping.start(4.05, r(1, 1)), Some(r(4, 1)));
        // Both ends are near one: the end is nearer.
        assert_eq!(snapping.start(2.08, r(72, 25)), Some(r(53, 25)));
    }

    #[test]
    fn a_moved_stretch_starts_no_earlier_than_0() {
        let snapping = snapping(&[r(1, 2)]);
        assert_eq!(snapping.start(-3.0, r(1, 1)), Some(Rational::ZERO));
        // Its end is near the target, but that would start it before 0.
        assert_eq!(snapping.start(-0.45, r(1, 1)), Some(Rational::ZERO));
    }
}
