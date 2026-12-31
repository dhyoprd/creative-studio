//! Canny's edge detector in whole numbers, so that every machine draws the
//! same outlines: the ones that OpenCV's `Canny` draws of an RGB picture with
//! its default arguments, which are what Models that follow edges have seen.

use studio_core::Millionths;

/// An RGB picture, 8 bits a sample, without padding.
pub(crate) struct Picture<'a> {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) rgb: &'a [u8],
}

/// How the colour changes at a pixel, to the right and downwards.
#[derive(Clone, Copy, Default)]
struct Change {
    across: i32,
    down: i32,
}

impl Change {
    fn size(self) -> i32 {
        self.across.abs() + self.down.abs()
    }
}

/// The tangent of 22.5°, in 32768ths: half way between straight across and a
/// slant.
const TANGENT: i64 = 13_573;

const WHITE: u8 = 255;

/// The outlines of `picture`, white on black: where its colour changes the
/// most compared with what lies to both sides, by more than `high`, or by
/// more than `low` and joined to where it does.
pub(crate) fn outlines(picture: &Picture<'_>, low: Millionths, high: Millionths) -> Vec<u8> {
    let (width, height) = (picture.width, picture.height);
    let changes = changes(picture);
    let sizes: Vec<i32> = changes.iter().map(|change| change.size()).collect();
    // Beyond the picture nothing changes.
    let size = |x: usize, y: usize, right: isize, down: isize| {
        let (x, y) = (x.wrapping_add_signed(right), y.wrapping_add_signed(down));
        match x < width && y < height {
            true => sizes[y * width + x],
            false => 0,
        }
    };
    let is_over = |size: i32, threshold: Millionths| {
        i64::from(size) * Millionths::ONE.millionths() > threshold.millionths()
    };

    let mut is_ridge = vec![false; width * height];
    let mut drawn = vec![0; picture.rgb.len()];
    let mut reached = Vec::new();
    for (at, &change) in changes.iter().enumerate() {
        let here = sizes[at];
        if !is_over(here, low) {
            continue;
        }
        let (x, y) = (at % width, at / width);
        let beside = |right, down| size(x, y, right, down);
        let (across, down) = (i64::from(change.across.abs()), i64::from(change.down.abs()));
        // Of two that are the same size, one is kept: the first across and
        // down, and neither at a slant.
        is_ridge[at] = if down << 15 < across * TANGENT {
            here > beside(-1, 0) && here >= beside(1, 0)
        } else if down << 15 > across * (TANGENT + (1 << 16)) {
            here > beside(0, -1) && here >= beside(0, 1)
        } else {
            let slant = if (change.across ^ change.down) < 0 {
                -1
            } else {
                1
            };
            here > beside(-slant, -1) && here > beside(slant, 1)
        };
        if is_ridge[at] && is_over(here, high) {
            is_ridge[at] = false;
            reached.push(at);
        }
    }
    // Each ridge that an outline reaches carries it on.
    while let Some(at) = reached.pop() {
        drawn[at * 3..at * 3 + 3].fill(WHITE);
        let (x, y) = (at % width, at / width);
        for y in y.saturating_sub(1)..=(y + 1).min(height - 1) {
            for x in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                let next = y * width + x;
                if std::mem::take(&mut is_ridge[next]) {
                    reached.push(next);
                }
            }
        }
    }
    drawn
}

/// The change at each pixel by Sobel's operator, in whichever of red, green
/// and blue it is the largest. The picture's border goes on beyond it.
fn changes(picture: &Picture<'_>) -> Vec<Change> {
    let (width, height) = (picture.width, picture.height);
    let mut changes = Vec::with_capacity(width * height);
    for y in 0..height {
        let line = |y: usize| &picture.rgb[y * width * 3..(y + 1) * width * 3];
        let lines = [
            line(y.saturating_sub(1)),
            line(y),
            line((y + 1).min(height - 1)),
        ];
        for x in 0..width {
            let columns = [x.saturating_sub(1), x, (x + 1).min(width - 1)];
            let mut largest = Change::default();
            for colour in 0..3 {
                let sample =
                    |down: usize, right: usize| i32::from(lines[down][columns[right] * 3 + colour]);
                let column = |right| sample(0, right) + 2 * sample(1, right) + sample(2, right);
                let row = |down| sample(down, 0) + 2 * sample(down, 1) + sample(down, 2);
                let change = Change {
                    across: column(2) - column(0),
                    down: row(2) - row(0),
                };
                if change.size() > largest.size() {
                    largest = change;
                }
            }
            changes.push(largest);
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 12;

    /// A grey picture of `WIDTH` by 12 pixels, each as light as `light` says.
    fn drawing(light: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let at = (0..WIDTH * 12).map(|at| light(at % WIDTH, at / WIDTH));
        at.flat_map(|light| [light; 3]).collect()
    }

    /// Where the outlines of `rgb` are, line by line.
    fn lines(rgb: &[u8], low: i64, high: i64) -> Vec<String> {
        let picture = Picture {
            width: WIDTH,
            height: rgb.len() / WIDTH / 3,
            rgb,
        };
        let [low, high] =
            [low, high].map(|whole| Millionths::from_millionths(whole * 1_000_000).unwrap());
        let drawn = outlines(&picture, low, high);
        assert_eq!(drawn.len(), rgb.len());
        let pixels: Vec<char> = drawn
            .chunks_exact(3)
            .map(|pixel| match pixel {
                [0, 0, 0] => '.',
                [WHITE, WHITE, WHITE] => '#',
                other => panic!("{other:?} is neither black nor white"),
            })
            .collect();
        pixels.chunks(WIDTH).map(String::from_iter).collect()
    }

    #[test]
    fn a_step_has_an_outline_one_pixel_wide_up_to_the_border() {
        let step = drawing(|x, _| if x < 6 { 0 } else { 100 });
        assert_eq!(lines(&step, 100, 200), [".....#......"; 12]);
        let step = drawing(|_, y| if y < 6 { 0 } else { 100 });
        let across = lines(&step, 100, 200);
        for (y, line) in across.iter().enumerate() {
            let expected = if y == 5 { "#" } else { "." };
            assert_eq!(line, &expected.repeat(WIDTH), "line {y}");
        }
    }

    #[test]
    fn a_faint_change_counts_only_where_it_carries_an_outline_on() {
        // The step fades from the top down: 4 times each lightness is its size.
        let fading = drawing(|x, y| if x < 6 { 0 } else { 100 - 8 * y as u8 });
        let count = |low, high| {
            let drawn = lines(&fading, low, high).concat();
            drawn.chars().filter(|pixel| *pixel == '#').count()
        };
        assert_eq!(count(50, 1000), 0, "nothing begins one");
        assert!(count(50, 300) > count(300, 300));
        assert!(count(300, 300) > 0);
        assert_eq!(count(50, 300), count(50, 50), "all of it is joined");
    }

    #[test]
    fn a_flat_picture_and_one_of_a_single_pixel_have_none() {
        let flat = drawing(|_, _| 90);
        assert!(
            lines(&flat, 0, 0)
                .concat()
                .chars()
                .all(|pixel| pixel == '.')
        );
        let picture = Picture {
            width: 1,
            height: 1,
            rgb: &[200, 10, 90],
        };
        assert_eq!(
            outlines(&picture, Millionths::ZERO, Millionths::ZERO),
            [0; 3]
        );
    }

    #[test]
    fn a_change_of_colour_alone_is_one() {
        // Both are as light, to anyone who weighs the three the same.
        let mut halves = drawing(|_, _| 0);
        for (at, pixel) in halves.chunks_exact_mut(3).enumerate() {
            pixel[if at % WIDTH < 6 { 0 } else { 2 }] = 200;
        }
        assert!(
            lines(&halves, 100, 200)
                .iter()
                .all(|line| line.contains('#'))
        );
    }
}
