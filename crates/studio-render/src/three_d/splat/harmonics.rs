//! Turning the spherical harmonics that colour a Gaussian by where it is seen
//! from.

use super::harmonic_count;

/// The harmonics of the first three degrees along `d`, without the constant one.
/// Their order and signs are those that captures are trained with.
fn along([x, y, z]: [f64; 3]) -> [f64; 15] {
    let (xx, yy, zz) = (x * x, y * y, z * z);
    [
        -0.488_602_511_902_919_9 * y,
        0.488_602_511_902_919_9 * z,
        -0.488_602_511_902_919_9 * x,
        1.092_548_430_592_079 * x * y,
        -1.092_548_430_592_079 * y * z,
        0.315_391_565_252_520 * (2.0 * zz - xx - yy),
        -1.092_548_430_592_079 * x * z,
        0.546_274_215_296_039_5 * (xx - yy),
        -0.590_043_589_926_643_5 * y * (3.0 * xx - yy),
        2.890_611_442_640_554 * x * y * z,
        -0.457_045_799_464_465_7 * y * (4.0 * zz - xx - yy),
        0.373_176_332_590_115_4 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.457_045_799_464_465_7 * x * (4.0 * zz - xx - yy),
        1.445_305_721_320_277 * z * (xx - yy),
        -0.590_043_589_926_643_5 * x * (xx - 3.0 * yy),
    ]
}

/// What a turn makes of harmonics. Those of each degree turn into one another.
pub(super) struct Turning {
    /// For each degree from 1 on, how much of each of its harmonics, column by
    /// column, goes into each, row by row.
    degrees: Vec<Vec<f64>>,
}

impl Turning {
    /// For harmonics up to `degree`, by the matrix of these columns, which are of
    /// length 1 and at right angles.
    pub(super) fn new(degree: u8, turn: [[f64; 3]; 3]) -> Turning {
        let before = |d: [f64; 3]| turn.map(|column| (0..3).map(|i| column[i] * d[i]).sum());
        let degrees = (1..=degree).map(|degree| {
            let (first, size) = (harmonic_count(degree - 1), 2 * usize::from(degree) + 1);
            // What is seen along enough directions after the turn is what was
            // seen along where they were before it.
            let directions = directions(size);
            let mut rows: Vec<Vec<f64>> = directions
                .map(|d| {
                    let (after, before) = (along(d), along(before(d)));
                    let side = |all: [f64; 15]| all[first..first + size].to_vec();
                    [side(after), side(before)].concat()
                })
                .collect();
            solve(&mut rows);
            rows.iter().flat_map(|row| row[size..].to_vec()).collect()
        });
        Turning {
            degrees: degrees.collect(),
        }
    }

    /// Turns `all` of one Gaussian, red, green and blue of each in turn.
    pub(super) fn turn(&self, all: &mut [f32]) {
        let mut from = 0;
        for rows in &self.degrees {
            let size = rows.len().isqrt();
            let of_degree = &mut all[from * 3..(from + size) * 3];
            let mut before = [0.0; 21];
            before[..size * 3].copy_from_slice(of_degree);
            for (at, turned) in of_degree.iter_mut().enumerate() {
                let (row, channel) = (&rows[at / 3 * size..][..size], at % 3);
                let parts = row.iter().enumerate();
                let sum: f64 = parts
                    .map(|(nth, share)| share * f64::from(before[nth * 3 + channel]))
                    .sum();
                *turned = sum as f32;
            }
            from += size;
        }
    }
}

/// So many directions, none of which the harmonics of a degree with as many
/// can't tell from the others: a spiral from one pole to the other.
fn directions(count: usize) -> impl Iterator<Item = [f64; 3]> {
    (0..count).map(move |nth| {
        let z = 0.9 - 1.7 * nth as f64 / (count - 1) as f64;
        let (sin, cos) = (nth as f64 * 2.4 + 0.3).sin_cos();
        let round = (1.0 - z * z).sqrt();
        [round * cos, round * sin, z]
    })
}

/// Gauss's elimination: makes the left half of `rows` the identity, and so the
/// right half what solves it.
fn solve(rows: &mut [Vec<f64>]) {
    for nth in 0..rows.len() {
        let largest = (nth..rows.len())
            .max_by(|a, b| rows[*a][nth].abs().total_cmp(&rows[*b][nth].abs()))
            .unwrap_or(nth);
        rows.swap(nth, largest);
        let pivot = rows[nth][nth];
        rows[nth].iter_mut().for_each(|value| *value /= pivot);
        let pivot = rows[nth].clone();
        for (_, row) in rows.iter_mut().enumerate().filter(|(at, _)| *at != nth) {
            let share = row[nth];
            for (value, pivot) in row.iter_mut().zip(&pivot) {
                *value -= share * pivot;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever turns a Gaussian, it looks from there as it did from where that
    /// was before.
    #[test]
    fn harmonics_turn_with_what_they_colour() {
        let (sin, cos) = 1.1_f64.sin_cos();
        let (tilt, rest) = (0.6, 0.8);
        // About z, and then about x.
        let turn = [
            [cos, sin * rest, sin * tilt],
            [-sin, cos * rest, cos * tilt],
            [0.0, -tilt, rest],
        ];
        let turning = Turning::new(3, turn);
        for nth in 0..15 {
            let mut all = [0.0; 45];
            all[nth * 3 + 1] = 1.0;
            turning.turn(&mut all);
            for d in directions(40) {
                let back = turn.map(|column| (0..3).map(|i| column[i] * d[i]).sum());
                let seen: f64 = (along(d).iter().enumerate())
                    .map(|(at, y)| y * f64::from(all[at * 3 + 1]))
                    .sum();
                assert!((seen - along(back)[nth]).abs() < 1e-6, "{nth} along {d:?}");
            }
            assert!((0..15).all(|at| all[at * 3] == 0.0 && all[at * 3 + 2] == 0.0));
        }
    }
}
