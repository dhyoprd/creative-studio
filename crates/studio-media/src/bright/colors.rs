//! Bringing colours to BT.709's primaries, which everything here works in.

/// Of light in one set of colours to another, row by row.
pub(super) type Matrix = [[f64; 3]; 3];

/// A chromaticity, as CIE's x and y.
pub(super) type Point = [f64; 2];

const D65: Point = [0.3127, 0.3290];
/// As much of every wavelength.
pub(super) const EQUAL_ENERGY: Point = [1.0 / 3.0, 1.0 / 3.0];

/// What a file's three numbers stand for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Colors {
    /// So much of each of these lights, which are `white` together.
    Rgb {
        red: Point,
        green: Point,
        blue: Point,
        white: Point,
    },
    /// CIE's X, Y and Z, of a scene whose white is this.
    Xyz { white: Point },
}

const BT709: Colors = Colors::Rgb {
    red: [0.64, 0.33],
    green: [0.30, 0.60],
    blue: [0.15, 0.06],
    white: D65,
};

impl Colors {
    /// These lights and their white, as files list them: the x and y of each.
    pub(super) fn of_lights([rx, ry, gx, gy, bx, by, wx, wy]: [f64; 8]) -> Colors {
        Colors::Rgb {
            red: [rx, ry],
            green: [gx, gy],
            blue: [bx, by],
            white: [wx, wy],
        }
    }

    /// What makes light in them light in BT.709's, or `None` if that is what
    /// it is. White stays white. Fails for lights that aren't three.
    pub(super) fn to_bt709(self) -> Result<Option<Matrix>, String> {
        let no_colors = || "the colours it says it has can't be".to_owned();
        let to_xyz = self.to_xyz().ok_or_else(no_colors)?;
        let from_xyz = BT709.to_xyz().and_then(|to_xyz| inverse(&to_xyz));
        let from_xyz = from_xyz.ok_or_else(no_colors)?;
        let whitened = product(&self.whitening().ok_or_else(no_colors)?, &to_xyz);
        let matrix = product(&from_xyz, &whitened);
        if matrix.iter().flatten().any(|number| !number.is_finite()) {
            return Err(no_colors());
        }
        // What a file says is rounded.
        let is_same = |row: usize, column: usize| {
            let same = if row == column { 1.0 } else { 0.0 };
            (matrix[row][column] - same).abs() < 1e-3
        };
        let is_bt709 = (0..3).all(|row| (0..3).all(|column| is_same(row, column)));
        Ok((!is_bt709).then_some(matrix))
    }

    fn to_xyz(self) -> Option<Matrix> {
        let Colors::Rgb {
            red,
            green,
            blue,
            white,
        } = self
        else {
            return Some(IDENTITY);
        };
        let [r, g, b] = [red, green, blue].map(|[x, y]| [x, y, 1.0 - x - y]);
        let lights = [0, 1, 2].map(|row| [r[row], g[row], b[row]]);
        let shares = times(&inverse(&lights)?, xyz(white)?);
        Some(lights.map(|row| [0, 1, 2].map(|light| row[light] * shares[light])))
    }

    /// What makes its white D65, as Bradford has the eye get used to another.
    fn whitening(self) -> Option<Matrix> {
        const CONES: Matrix = [
            [0.8951, 0.2664, -0.1614],
            [-0.7502, 1.7135, 0.0367],
            [0.0389, -0.0685, 1.0296],
        ];
        let (Colors::Rgb { white, .. } | Colors::Xyz { white }) = self;
        let (from, to) = (times(&CONES, xyz(white)?), times(&CONES, xyz(D65)?));
        let scaled = [0, 1, 2].map(|cone| CONES[cone].map(|n| n * to[cone] / from[cone]));
        Some(product(&inverse(&CONES)?, &scaled))
    }
}

pub(super) fn apply(matrix: &Matrix, light: [f32; 3]) -> [f32; 3] {
    times(matrix, light.map(f64::from)).map(|number| number as f32)
}

const IDENTITY: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Light of this chromaticity whose Y is 1.
fn xyz([x, y]: Point) -> Option<[f64; 3]> {
    (y > 0.0).then(|| [x / y, 1.0, (1.0 - x - y) / y])
}

fn times(matrix: &Matrix, light: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * light[0] + row[1] * light[1] + row[2] * light[2])
}

/// What does as `first` does, and then as `then` does.
fn product(then: &Matrix, first: &Matrix) -> Matrix {
    then.map(|row| [0, 1, 2].map(|column| (0..3).map(|i| row[i] * first[i][column]).sum()))
}

fn inverse(m: &Matrix) -> Option<Matrix> {
    let minor = |row: usize, column: usize| {
        let (r, c) = ([1, 2, 0, 1], [1, 2, 0, 1]);
        let (r0, r1, c0, c1) = (r[row], r[row + 1], c[column], c[column + 1]);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let size: f64 = (0..3).map(|column| m[0][column] * minor(0, column)).sum();
    if !size.is_finite() || size.abs() < 1e-9 {
        return None;
    }
    Some([0, 1, 2].map(|row| [0, 1, 2].map(|column| minor(column, row) / size)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACEScg, which most films are rendered in. The expected numbers are those
    /// that its users publish, by Bradford too.
    #[test]
    fn colors_of_acescg_are_brought_to_bt709() {
        let acescg = [0.713, 0.293, 0.165, 0.830, 0.128, 0.044, 0.32168, 0.33767];
        let matrix = Colors::of_lights(acescg).to_bt709().unwrap().unwrap();

        let expected = [
            [1.70505, -0.62179, -0.08326],
            [-0.13026, 1.14080, -0.01055],
            [-0.02400, -0.12897, 1.15297],
        ];
        for (row, expected) in matrix.iter().zip(expected) {
            for (number, expected) in row.iter().zip(expected) {
                assert!((number - expected).abs() < 1e-3, "{matrix:?}");
            }
        }
        let white = apply(&matrix, [40.0; 3]);
        assert!(white.iter().all(|share| (share - 40.0).abs() < 1e-3));
    }

    #[test]
    fn xyz_is_brought_to_bt709_and_bt709_is_left_as_it_is() {
        let xyz = Colors::Xyz {
            white: EQUAL_ENERGY,
        };
        let matrix = xyz.to_bt709().unwrap().unwrap();
        let white = apply(&matrix, [2.0; 3]);
        assert!(white.iter().all(|share| (share - 2.0).abs() < 1e-3));

        let rounded = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.329];
        let rounded = Colors::of_lights(rounded.map(|n: f64| f64::from(n as f32)));
        assert_eq!(rounded.to_bt709(), Ok(None));
    }

    #[test]
    fn colors_that_cannot_be_are_refused() {
        for lights in [[0.0; 8], [0.3; 8], [f64::NAN; 8]] {
            assert!(Colors::of_lights(lights).to_bt709().is_err(), "{lights:?}");
        }
    }
}
