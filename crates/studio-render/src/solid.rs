//! What a mesh is to a pointer: its triangles and nothing of their looks, kept in
//! memory to be found by a ray.

use crate::three_d::{Surface, bounds};
use crate::view::{Matrix, along, apply, cross, dot};

/// Triangles in the own space of an Asset.
#[derive(Debug, Clone, Default)]
pub(crate) struct Solid {
    corners: Vec<[f32; 3]>,
    /// Three for each triangle, counter-clockwise as seen from its front.
    indices: Vec<u32>,
    bounds: [[f64; 3]; 2],
    is_two_sided: bool,
}

/// What is straight ahead: `from` and, for each 1 further on, once more `way`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ray {
    pub from: [f64; 3],
    pub way: [f64; 3],
}

impl Ray {
    pub fn at(&self, far: f64) -> [f64; 3] {
        along(self.from, self.way, far)
    }

    /// The same as it is where `matrix` takes it. What is on it is as far on there.
    pub fn through(&self, matrix: &Matrix) -> Ray {
        let [x, y, z] = self.from;
        let [right, up, back] = self.way;
        let point = apply(matrix, [x, y, z, 1.0]);
        let way = apply(matrix, [right, up, back, 0.0]);
        Ray {
            from: [point[0], point[1], point[2]],
            way: [way[0], way[1], way[2]],
        }
    }

    /// How far on it gets into the box with these opposite corners, if it does.
    pub fn enters(&self, [from, to]: [[f64; 3]; 2]) -> Option<f64> {
        let (mut near, mut far) = (0.0_f64, f64::INFINITY);
        for axis in 0..3 {
            if self.way[axis] == 0.0 {
                if self.from[axis] < from[axis] || self.from[axis] > to[axis] {
                    return None;
                }
                continue;
            }
            let [a, b] = [from, to].map(|side| (side[axis] - self.from[axis]) / self.way[axis]);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        (near <= far).then_some(near)
    }

    /// How far on it goes through a triangle with this `normal`, if it does.
    fn through_triangle(&self, [a, b, c]: [[f64; 3]; 3], normal: [f64; 3]) -> Option<f64> {
        let steep = dot(normal, self.way);
        if steep == 0.0 {
            return None;
        }
        let less = |a: [f64; 3], b: [f64; 3]| [0, 1, 2].map(|i| a[i] - b[i]);
        let far = dot(normal, less(a, self.from)) / steep;
        // It is on the same side of each of them, or on the edge that two share.
        let turned = cross(less(a, self.from), self.way);
        let v = dot(turned, less(c, a)) / steep;
        let w = -dot(turned, less(b, a)) / steep;
        (v >= 0.0 && w >= 0.0 && v + w <= 1.0).then_some(far)
    }
}

impl Solid {
    pub fn new(surfaces: &[&Surface], is_two_sided: bool) -> Solid {
        let corners = surfaces.iter().flat_map(|surface| &surface.vertices);
        let corners: Vec<_> = corners.map(|vertex| vertex.position).collect();
        let mut first = 0;
        let indices = surfaces.iter().flat_map(|surface| {
            let before = first;
            first += surface.vertices.len() as u32;
            surface.indices.iter().map(move |index| before + index)
        });
        let indices = indices.collect();
        let bounds = bounds(corners.iter().copied()).unwrap_or_default();
        Solid {
            bounds: bounds.map(|corner| corner.map(f64::from)),
            corners,
            indices,
            is_two_sided,
        }
    }

    /// The corners with the least and the most x, y and z.
    pub fn bounds(&self) -> [[f64; 3]; 2] {
        self.bounds
    }

    /// Three for each triangle, among all corners of its surfaces in their order.
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    pub fn is_two_sided(&self) -> bool {
        self.is_two_sided
    }

    pub fn corners(&self) -> impl Iterator<Item = [f64; 3]> {
        self.corners.iter().map(|corner| corner.map(f64::from))
    }

    pub fn triangles(&self) -> impl Iterator<Item = [[f64; 3]; 3]> {
        let triangles = self.indices.as_chunks::<3>().0.iter();
        triangles.map(|triangle| {
            let corner = |index: u32| self.corners[index as usize].map(f64::from);
            triangle.map(corner)
        })
    }

    /// How far on `ray` first meets what is drawn of it, at least `near` away, and
    /// which way that faces. The ray is in its own space too.
    pub fn hit(&self, ray: &Ray, near: f64) -> Option<(f64, [f64; 3])> {
        ray.enters(self.bounds)?;
        let mut first: Option<(f64, [f64; 3])> = None;
        for [a, b, c] in self.triangles() {
            let side = |to: [f64; 3]| [0, 1, 2].map(|i| to[i] - a[i]);
            let normal = cross(side(b), side(c));
            if !self.is_two_sided && dot(normal, ray.way) > 0.0 {
                continue;
            }
            let Some(far) = ray.through_triangle([a, b, c], normal) else {
                continue;
            };
            if far >= near && first.is_none_or(|(nearest, _)| far < nearest) {
                first = Some((far, normal));
            }
        }
        first
    }
}

/// How low and how high a triangle is over `area`, seen from above: its corners one
/// after the other, with what is inside always on the same side. `None` if it is
/// nowhere over it.
pub(crate) fn heights_over(triangle: [[f64; 3]; 3], area: &[[f64; 2]]) -> Option<[f64; 2]> {
    /// So that what is as thin as a line still has something over it.
    const EDGE: f64 = 1e-9;
    let mut corners = triangle.to_vec();
    for (at, from) in area.iter().enumerate() {
        let to = area[(at + 1) % area.len()];
        let along = [to[0] - from[0], to[1] - from[1]];
        let length = along[0].hypot(along[1]);
        if length == 0.0 {
            continue;
        }
        // How far inside of this side.
        let inside = |[x, _, z]: &[f64; 3]| {
            (along[0] * (z - from[1]) - along[1] * (x - from[0])) / length + EDGE
        };
        let mut kept = Vec::with_capacity(corners.len() + 1);
        for (at, corner) in corners.iter().enumerate() {
            let next = &corners[(at + 1) % corners.len()];
            let (here, there) = (inside(corner), inside(next));
            if here >= 0.0 {
                kept.push(*corner);
            }
            if (here >= 0.0) != (there >= 0.0) {
                let share = here / (here - there);
                kept.push([0, 1, 2].map(|i| corner[i] + (next[i] - corner[i]) * share));
            }
        }
        corners = kept;
    }
    let heights = || corners.iter().map(|corner| corner[1]);
    Some([heights().reduce(f64::min)?, heights().reduce(f64::max)?])
}

/// What `points` are all within, seen from above, as [`heights_over`] takes it.
pub(crate) fn outline(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    let turns = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let half = |points: &mut dyn Iterator<Item = [f64; 2]>| {
        let mut side: Vec<[f64; 2]> = Vec::new();
        for point in points {
            while let [.., a, b] = side[..]
                && turns(a, b, point) <= 0.0
            {
                side.pop();
            }
            side.push(point);
        }
        // The other half begins with it.
        side.pop();
        side
    };
    let mut around = half(&mut points.iter().copied());
    around.extend(half(&mut points.iter().rev().copied()));
    around
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: [[f64; 3]; 3] = [[0.0, 1.0, 0.0], [0.0, 1.0, 4.0], [4.0, 1.0, 0.0]];

    #[test]
    fn a_ray_goes_through_a_triangle_or_beside_it() {
        let down = |x, z| Ray {
            from: [x, 5.0, z],
            way: [0.0, -2.0, 0.0],
        };
        let normal = [0.0, 16.0, 0.0];
        for (x, z, far) in [
            (1.0, 1.0, Some(2.0)),
            (0.0, 0.0, Some(2.0)),
            (3.0, 3.0, None),
            (-0.1, 1.0, None),
            (1.0, -0.1, None),
        ] {
            let found = down(x, z).through_triangle(FLAT, normal);
            assert_eq!(found, far, "{x}, {z}");
        }
    }

    #[test]
    fn a_ray_gets_into_a_box_from_outside_and_is_there_inside() {
        let a_box = [[-1.0; 3], [1.0; 3]];
        let ray = |from, way| Ray { from, way };
        let ahead = ray([0.0, 0.0, 5.0], [0.0, 0.0, -1.0]);
        assert_eq!(ahead.enters(a_box), Some(4.0));
        let inside = ray([0.0; 3], [0.0, 0.0, -1.0]);
        assert_eq!(inside.enters(a_box), Some(0.0));
        let away = ray([0.0, 0.0, 5.0], [0.0, 0.0, 1.0]);
        assert_eq!(away.enters(a_box), None);
        let beside = ray([2.0, 0.0, 5.0], [0.0, 0.0, -1.0]);
        assert_eq!(beside.enters(a_box), None);
    }

    #[test]
    fn heights_are_those_over_the_area() {
        // It rises from 0 at x = 0 to 4 at x = 4.
        let slope = [[0.0, 0.0, -9.0], [0.0, 0.0, 9.0], [4.0, 4.0, 0.0]];
        let over = |from: f64, to: f64| {
            let corners = [[from, -0.5], [to, -0.5], [to, 0.5], [from, 0.5]];
            heights_over(slope, &outline(corners.to_vec()))
        };
        let [low, high] = over(1.0, 2.0).unwrap();
        assert!((low - 1.0).abs() < 1e-6 && (high - 2.0).abs() < 1e-6);
        assert_eq!(over(-2.0, -1.0), None);
        // It lies all around the area, without a corner in it.
        let small = [[0.5, 0.5], [0.6, 0.5], [0.6, 0.6]];
        assert_eq!(heights_over(FLAT, &small), Some([1.0, 1.0]));
        // Something flat that stands upright is as thin as a line from above.
        let line = outline(vec![[0.5, 0.5], [1.0, 1.0], [0.7, 0.7]]);
        assert_eq!(line.len(), 2);
        assert_eq!(heights_over(FLAT, &line), Some([1.0, 1.0]));
    }

    #[test]
    fn an_outline_has_the_outer_corners_alone() {
        let points = [
            [0.0, 0.0],
            [1.0, 0.0],
            [2.0, 0.0],
            [1.0, 0.5],
            [2.0, 2.0],
            [0.0, 2.0],
            [0.0, 0.0],
        ];
        let around = outline(points.to_vec());
        assert_eq!(around, [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]);
    }
}
