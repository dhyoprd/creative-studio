//! Where a Set is looked at from, as the two matrices that take a point of
//! the world to the picture.

use studio_core::{Camera, Format, Millionths};

use crate::solid::Ray;

/// A matrix, column by column. It is applied to a point from the left.
pub type Matrix = [[f64; 4]; 4];

/// The nearest and farthest that the lens view shows, in metres.
pub const LENS_REACH: (f64, f64) = (0.05, 10_000.0);
/// The same for the view from outside, as shares of how far away it is.
const OUTSIDE_REACH: (f64, f64) = (0.01, 1_000.0);
/// How much of the world the view from outside takes in along the picture's
/// shorter side, in radians.
const OUTSIDE_VIEW: f64 = 40.0 * std::f64::consts::PI / 180.0;

/// An eye in the world and what it sees. Its axes are the camera's own: right,
/// up and backward.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub(crate) at: [f64; 3],
    axes: [[f64; 3]; 3],
    /// Half of what is seen at a distance of 1, across and up.
    half: [f64; 2],
    near: f64,
    far: f64,
}

impl View {
    /// What `camera` films for a picture of `format`'s shape.
    pub fn through(camera: &Camera, format: Format) -> View {
        let focal_length = camera.focal_length.value();
        View {
            at: values(camera.position),
            axes: camera.axes(),
            half: camera.framed(format).map(|side| side / 2.0 / focal_length),
            near: LENS_REACH.0,
            far: LENS_REACH.1,
        }
    }

    /// What is seen from `orbit` in a picture `aspect` times as wide as high.
    pub fn outside(orbit: &Orbit, aspect: f64) -> View {
        let half = (OUTSIDE_VIEW / 2.0).tan();
        let axes = orbit.axes();
        View {
            at: along(orbit.target, axes[2], orbit.distance),
            axes,
            half: match aspect >= 1.0 {
                true => [half * aspect, half],
                false => [half, half / aspect],
            },
            near: orbit.distance * OUTSIDE_REACH.0,
            far: orbit.distance * OUTSIDE_REACH.1,
        }
    }

    /// From the world to the eye's own axes.
    pub fn to_eye(&self) -> Matrix {
        let [x, y, z] = self.axes;
        let away = |axis| -dot(axis, self.at);
        [
            [x[0], y[0], z[0], 0.0],
            [x[1], y[1], z[1], 0.0],
            [x[2], y[2], z[2], 0.0],
            [away(x), away(y), away(z), 1.0],
        ]
    }

    /// From the eye's own axes to clip space as `wgpu` has it: 0 is as near
    /// as anything is shown, and 1 as far.
    pub fn to_clip(&self) -> Matrix {
        let (near, far) = (self.near, self.far);
        [
            [1.0 / self.half[0], 0.0, 0.0, 0.0],
            [0.0, 1.0 / self.half[1], 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [0.0, 0.0, near * far / (near - far), 0.0],
        ]
    }

    /// Where `point` is in the picture: from -1 at its left to 1 at its
    /// right, and from -1 at its bottom to 1 at its top. `None` if it isn't
    /// in front.
    pub fn seen(&self, point: [f64; 3]) -> Option<[f64; 2]> {
        let eye = apply(&self.to_eye(), [point[0], point[1], point[2], 1.0]);
        let clip = apply(&self.to_clip(), eye);
        (clip[2] >= 0.0).then(|| [clip[0] / clip[3], clip[1] / clip[3]])
    }

    /// From the eye to the middle of the picture, 1 away, and from there to its right
    /// and its upper edge.
    pub(crate) fn towards(&self) -> [[f64; 3]; 3] {
        let [right, up, back] = self.axes;
        [
            back.map(|part| -part),
            right.map(|part| part * self.half[0]),
            up.map(|part| part * self.half[1]),
        ]
    }

    /// What is at `point` of the picture, as [`View::seen`] has it. One more of its way
    /// is one farther ahead.
    pub(crate) fn ray(&self, [right, up]: [f64; 2]) -> Ray {
        let [ahead, x, y] = self.towards();
        Ray {
            from: self.at,
            way: along(along(ahead, x, right), y, up),
        }
    }

    /// How far ahead `point` is, at the same everywhere in a plane across the view.
    pub(crate) fn depth(&self, point: [f64; 3]) -> f64 {
        dot(self.axes[2], self.at) - dot(self.axes[2], point)
    }

    /// The nearest that is shown.
    pub(crate) fn near(&self) -> f64 {
        self.near
    }

    /// The nearest and the farthest that is shown.
    pub(crate) fn reach(&self) -> [f64; 2] {
        [self.near, self.far]
    }

    /// Half of what is seen `distance` away, across and up, in metres.
    pub(crate) fn half_at(&self, distance: f64) -> [f64; 2] {
        self.half.map(|half| half * distance)
    }

    /// How far `point` is from the eye.
    pub(crate) fn distance(&self, point: [f64; 3]) -> f64 {
        let away = [0, 1, 2].map(|i| point[i] - self.at[i]);
        length(away)
    }
}

/// An eye that turns about a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    /// What it looks at.
    pub target: [f64; 3],
    /// How far from that it is, in metres.
    pub distance: f64,
    /// How far around the up axis it is from looking along -z, in radians.
    pub around: f64,
    /// How far above the horizon it is, in radians.
    pub above: f64,
}

impl Default for Orbit {
    /// From where the camera of a Shot that nobody has directed is seen beside
    /// what it films.
    fn default() -> Orbit {
        Orbit {
            target: [0.0, 0.9, 1.8],
            distance: 9.0,
            around: 0.9,
            above: 0.35,
        }
    }
}

impl Orbit {
    /// The steepest it looks up or down: a little short of upright, where
    /// left and right would be lost.
    const STEEPEST: f64 = 1.5;
    /// The nearest and the farthest it goes, in metres.
    const REACH: (f64, f64) = (0.2, 100_000.0);

    /// Turned about its target, in radians.
    pub fn turned(self, around: f64, above: f64) -> Orbit {
        Orbit {
            around: (self.around + around) % std::f64::consts::TAU,
            above: (self.above + above).clamp(-Self::STEEPEST, Self::STEEPEST),
            ..self
        }
    }

    /// Moved across the picture together with its target, in shares of the
    /// picture's shorter side.
    pub fn moved(self, right: f64, up: f64) -> Orbit {
        let [x, y, _] = self.axes();
        let across = 2.0 * (OUTSIDE_VIEW / 2.0).tan() * self.distance;
        let target = along(self.target, x, right * across);
        Orbit {
            target: along(target, y, up * across),
            ..self
        }
    }

    /// As near again to its target as `factor` says: at 2, half as far away.
    pub fn nearer(self, factor: f64) -> Orbit {
        Orbit {
            distance: (self.distance / factor).clamp(Self::REACH.0, Self::REACH.1),
            ..self
        }
    }

    /// As near to the box with these opposite corners as it can be seen whole from, in
    /// the middle of a picture `aspect` times as wide as high. It is looked at `around`
    /// and from `above` as an [`Orbit`] has them.
    pub(crate) fn about(
        [from, to]: [[f64; 3]; 2],
        [around, above]: [f64; 2],
        aspect: f64,
    ) -> Orbit {
        let orbit = Orbit {
            target: [0, 1, 2].map(|i| (from[i] + to[i]) / 2.0),
            distance: 1.0,
            around,
            above,
        };
        let half = View::outside(&orbit, aspect).half;
        let half_sides = [0, 1, 2].map(|i| (to[i] - from[i]) / 2.0);
        // What sticks out farthest to either side is a corner.
        let [right, up, back] =
            (orbit.axes()).map(|axis| -> [f64; 3] { [0, 1, 2].map(|i| axis[i] * half_sides[i]) });
        let away = (0..4).flat_map(|corner| {
            let sides = [1.0, side_of(corner, 0), side_of(corner, 1)];
            let along = |axis: [f64; 3]| dot(axis, sides);
            let near = along(back);
            [
                along(right).abs() / half[0] + near.abs(),
                along(up).abs() / half[1] + near.abs(),
            ]
        });
        Orbit {
            distance: away.fold(0.0, f64::max),
            ..orbit
        }
    }

    /// Its own right, up and backward directions.
    fn axes(&self) -> [[f64; 3]; 3] {
        let (sin, cos) = self.around.sin_cos();
        let (high, flat) = self.above.sin_cos();
        [
            [cos, 0.0, -sin],
            [-high * sin, flat, -high * cos],
            [flat * sin, high, flat * cos],
        ]
    }
}

fn side_of(bits: usize, which: usize) -> f64 {
    if bits >> which & 1 == 0 { 1.0 } else { -1.0 }
}

/// `matrix` times `point`.
pub(crate) fn apply(matrix: &Matrix, point: [f64; 4]) -> [f64; 4] {
    std::array::from_fn(|row| {
        (0..4)
            .map(|column| matrix[column][row] * point[column])
            .sum()
    })
}

/// `matrix` times `other`.
pub(crate) fn after(matrix: &Matrix, other: &Matrix) -> Matrix {
    other.map(|column| apply(matrix, column))
}

/// What takes back where `matrix` takes a point, if that is a transform alone: a
/// turn, a scale and a way. `None` if it makes everything flat.
pub(crate) fn inverse(matrix: &Matrix) -> Option<Matrix> {
    let [x, y, z, way] = matrix.map(|[x, y, z, _]| [x, y, z]);
    let size = dot(cross(x, y), z);
    if size == 0.0 {
        return None;
    }
    let rows = [cross(y, z), cross(z, x), cross(x, y)].map(|row| row.map(|part| part / size));
    let column = |axis: usize| [rows[0][axis], rows[1][axis], rows[2][axis], 0.0];
    let [a, b, c] = rows.map(|row| -dot(row, way));
    Some([column(0), column(1), column(2), [a, b, c, 1.0]])
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn length(vector: [f64; 3]) -> f64 {
    dot(vector, vector).sqrt()
}

/// `vector` with a length of 1.
pub(crate) fn unit(vector: [f64; 3]) -> [f64; 3] {
    let length = length(vector);
    vector.map(|x| x / length)
}

/// The numbers that a Set keeps of a place, a direction or a colour.
pub(crate) fn values(numbers: [Millionths; 3]) -> [f64; 3] {
    numbers.map(Millionths::value)
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `length` from `from` in the direction `axis`.
pub(crate) fn along(from: [f64; 3], axis: [f64; 3], length: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| from[i] + axis[i] * length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: [f64; 2], b: [f64; 2]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    #[test]
    fn an_orbit_has_its_target_in_the_middle_however_it_is_turned() {
        let mut orbit = Orbit::default();
        for _ in 0..40 {
            orbit = orbit.turned(0.5, 0.2).moved(0.1, -0.1).nearer(1.05);
            let seen = View::outside(&orbit, 1.5).seen(orbit.target);
            assert!(near(seen.unwrap(), [0.0, 0.0]), "{orbit:?}");
            // Up stays up.
            let above = along(orbit.target, [0.0, 1.0, 0.0], 0.1 * orbit.distance);
            let above = View::outside(&orbit, 1.5).seen(above).unwrap();
            assert!(above[1] > 0.0 && above[0].abs() < 1e-9, "{above:?}");
        }
    }

    #[test]
    fn moving_an_orbit_takes_the_world_with_the_pointer() {
        let orbit = Orbit::default();
        // The target goes left by a quarter of the picture as the eye goes
        // right by it.
        let moved = orbit.moved(0.25, 0.0);
        let seen = View::outside(&moved, 1.0).seen(orbit.target).unwrap();
        assert!(near(seen, [-0.5, 0.0]), "{seen:?}");
    }

    #[test]
    fn a_ray_goes_through_what_is_seen_there() {
        let view = View::outside(&Orbit::default(), 1.5);
        for point in [[0.0, 0.0], [0.7, -0.4], [-1.0, 1.0]] {
            let at = view.ray(point).at(3.0);
            assert!(near(view.seen(at).unwrap(), point), "{point:?}");
            assert!((view.depth(at) - 3.0).abs() < 1e-9);
        }
    }

    #[test]
    fn an_inverse_takes_everything_back() {
        let matrix = [
            [0.0, 2.0, 0.0, 0.0],
            [-3.0, 0.0, 1.0, 0.0],
            [0.0, 0.5, -1.0, 0.0],
            [7.0, -8.0, 9.0, 1.0],
        ];
        let point = [1.0, 2.0, 3.0, 1.0];
        let back = apply(&inverse(&matrix).unwrap(), apply(&matrix, point));
        let is_same = |(a, b): (f64, f64)| (a - b).abs() < 1e-9;
        assert!(back.into_iter().zip(point).all(is_same), "{back:?}");
        let flat = [matrix[0], matrix[0], matrix[2], matrix[3]];
        assert_eq!(inverse(&flat), None);
    }

    #[test]
    fn what_is_behind_the_eye_is_not_seen() {
        let orbit = Orbit::default();
        let view = View::outside(&orbit, 1.0);
        let behind = along(view.at, view.axes[2], 1.0);
        assert_eq!(view.seen(behind), None);
    }
}
