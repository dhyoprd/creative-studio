//! What is drawn of a Set: the ground, a person, and from outside the lights,
//! and the camera with its path and keys.

use studio_core::{Camera, CameraKey, CameraPath, Color, Format, Light, LightKind, Rational};

use super::DrawState;
use super::pick::light_position;
use crate::view::{Matrix, View, along, apply, cross, unit, values};

/// Colours in linear light.
type Colour = [f32; 3];
/// How long what shows where a light shines is, in metres.
pub(super) const SHINES: f64 = 0.8;
/// How far before its lens the camera's picture is drawn, in metres.
const CAMERA_LENGTH: f64 = 0.7;
const GRID: Colour = [0.06, 0.06, 0.07];
/// Every tenth line of the grid.
const TENTH: Colour = [0.16, 0.16, 0.18];
const X_AXIS: Colour = [0.45, 0.08, 0.08];
const Z_AXIS: Colour = [0.08, 0.16, 0.50];
const PERSON: Colour = [0.42, 0.36, 0.30];
const PATH: Colour = [0.05, 0.55, 0.65];
const KEY: Colour = [0.10, 0.75, 0.85];
const CAMERA: Colour = [1.0, 0.62, 0.10];
/// What is selected.
const SELECTED: Colour = [1.0, 0.95, 0.35];
/// The box of what is still read, and of what can't be.
const WAITING: Colour = [0.35, 0.38, 0.45];
const REFUSED: Colour = [0.80, 0.12, 0.10];

/// How many metres of grid there are to each side.
const GRID_REACH: i64 = 40;
/// The most pieces a path is drawn in, and the most between two keys.
const PIECES: usize = 4096;
const PIECES_OF_A_SPAN: usize = 48;

/// A line of its own width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Line {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub colour: Colour,
    /// In pixels.
    pub width: f32,
    /// Whether it gets fainter away from the middle of the grid.
    pub fades: bool,
}

/// A corner of a triangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Corner {
    pub at: [f64; 3],
    pub normal: [f64; 3],
    pub colour: Colour,
}

#[derive(Debug, Default)]
pub(super) struct Drawing {
    pub lines: Vec<Line>,
    /// Three for each triangle.
    pub corners: Vec<Corner>,
    /// The middle of the grid.
    pub middle: [f64; 3],
}

impl Drawing {
    /// The ground about what is under `view`, and a person who stands where
    /// the world begins and faces along z.
    pub fn new(view: &View) -> Drawing {
        let middle = [view.at[0].round(), 0.0, view.at[2].round()];
        let mut drawing = Drawing {
            middle,
            ..Drawing::default()
        };
        drawing.ground();
        drawing.person([0.0; 3]);
        drawing
    }

    fn line(&mut self, from: [f64; 3], to: [f64; 3], colour: Colour, width: f32) {
        self.lines.push(Line {
            from,
            to,
            colour,
            width,
            fades: false,
        });
    }

    /// The box with these opposite corners, where `place` puts it.
    pub fn a_box(&mut self, [from, to]: [[f64; 3]; 2], place: &Matrix, colour: Colour) {
        let corner = |which: usize| {
            let at = |axis: usize| match which >> axis & 1 {
                0 => from[axis],
                _ => to[axis],
            };
            let [x, y, z, _] = apply(place, [at(0), at(1), at(2), 1.0]);
            [x, y, z]
        };
        for which in 0..8 {
            for axis in (0..3).filter(|axis| which >> axis & 1 == 0) {
                self.line(corner(which), corner(which | 1 << axis), colour, 1.5);
            }
        }
    }

    /// Lines a metre apart.
    fn ground(&mut self) {
        let reach = GRID_REACH as f64;
        let [x, _, z] = self.middle;
        for n in -GRID_REACH..=GRID_REACH {
            let (across, along) = (x + n as f64, z + n as f64);
            let look = |at: f64, axis| match at {
                0.0 => (axis, 2.0),
                at if at % 10.0 == 0.0 => (TENTH, 1.5),
                _ => (GRID, 1.0),
            };
            // The axis z is where x is 0.
            for ((colour, width), from, to) in [
                (
                    look(across, Z_AXIS),
                    [across, 0.0, z - reach],
                    [across, 0.0, z + reach],
                ),
                (
                    look(along, X_AXIS),
                    [x - reach, 0.0, along],
                    [x + reach, 0.0, along],
                ),
            ] {
                self.lines.push(Line {
                    from,
                    to,
                    colour,
                    width,
                    fades: true,
                });
            }
        }
    }

    /// One with their feet `at` somewhere, 1.75 metres high.
    pub fn person(&mut self, at: [f64; 3]) {
        let first = self.corners.len();
        let limbs = [
            // The head, the neck and the body.
            ([0.0, 1.61, 0.0], [0.0, 1.65, 0.01], 0.10),
            ([0.0, 1.42, 0.0], [0.0, 1.55, 0.0], 0.05),
            ([-0.06, 1.28, 0.0], [0.06, 1.28, 0.0], 0.13),
            ([-0.03, 1.05, 0.0], [0.03, 1.05, 0.0], 0.12),
        ];
        for (from, to, radius) in limbs {
            self.limb(from, to, radius);
        }
        for side in [-1.0, 1.0] {
            let limbs = [
                // The leg, the foot, and the arm above and below its elbow.
                ([0.09 * side, 0.90, 0.0], [0.11 * side, 0.10, 0.0], 0.075),
                ([0.11 * side, 0.05, 0.0], [0.12 * side, 0.05, 0.16], 0.05),
                ([0.20 * side, 1.36, 0.0], [0.27 * side, 1.08, 0.0], 0.045),
                ([0.27 * side, 1.08, 0.0], [0.28 * side, 0.82, 0.06], 0.04),
            ];
            for (from, to, radius) in limbs {
                self.limb(from, to, radius);
            }
        }
        for corner in &mut self.corners[first..] {
            corner.at = along(at, corner.at, 1.0);
        }
    }

    /// A rod with round ends.
    fn limb(&mut self, from: [f64; 3], to: [f64; 3], radius: f64) {
        const AROUND: usize = 12;
        const ROUND: usize = 4;
        let axis = unit([0, 1, 2].map(|i| to[i] - from[i]));
        let [aside, other] = across(axis);
        // Rings from one tip to the other: which end each is about, and how
        // far along the axis its normals lean.
        let quarter = std::f64::consts::FRAC_PI_2;
        let lean = |n: usize| quarter * n as f64 / ROUND as f64;
        let begin = (0..=ROUND).map(|n| (from, lean(n) - quarter));
        let rings: Vec<_> = begin.chain((0..=ROUND).map(|n| (to, lean(n)))).collect();
        let corner = |(end, lean): ([f64; 3], f64), turn: usize| {
            let turn = std::f64::consts::TAU * turn as f64 / AROUND as f64;
            let round = along([0.0; 3], aside, turn.cos() * lean.cos());
            let round = along(round, other, turn.sin() * lean.cos());
            let normal = along(round, axis, lean.sin());
            Corner {
                at: along(end, normal, radius),
                normal,
                colour: PERSON,
            }
        };
        for two in rings.windows(2) {
            for turn in 0..AROUND {
                let [a, b] = [corner(two[0], turn), corner(two[0], turn + 1)];
                let [c, d] = [corner(two[1], turn), corner(two[1], turn + 1)];
                self.corners.extend([a, b, c, c, b, d]);
            }
        }
    }

    /// Where the camera goes, by core's own evaluator.
    pub fn path(&mut self, path: &CameraPath) {
        let keys = path.keys();
        let pieces = (PIECES / keys.len()).clamp(1, PIECES_OF_A_SPAN);
        for two in keys.windows(2) {
            let mut from = position(&two[0].camera);
            for piece in 1..=pieces {
                let to = position(&between(path, two, piece, pieces));
                if from != to {
                    self.line(from, to, PATH, 2.0);
                }
                from = to;
            }
        }
    }

    /// A mark at each key, as large in the picture wherever it is. Those at
    /// `time` are larger.
    pub fn keys(&mut self, path: &CameraPath, time: Rational, view: &View) {
        for key in path.keys() {
            let at = position(&key.camera);
            let share = if key.time == time { 0.014 } else { 0.008 };
            let size = share * view.distance(at);
            for side in 0..8 {
                let sign = |bit: usize| if side >> bit & 1 == 0 { 1.0 } else { -1.0 };
                let tips = [0, 1, 2].map(|axis| {
                    let mut tip = at;
                    tip[axis] += sign(axis) * size;
                    tip
                });
                let normal = unit([sign(0), sign(1), sign(2)]);
                self.corners.extend(tips.map(|at| Corner {
                    at,
                    normal,
                    colour: KEY,
                }));
            }
        }
    }

    /// Where `light` is, in its own colour, and where it shines.
    pub fn light(&mut self, light: &Light, view: &View, is_selected: bool) {
        let colour = match is_selected {
            true => SELECTED,
            false => of_light(light.settings.color),
        };
        let position = light_position(&light.settings.kind);
        match light.settings.kind {
            LightKind::Point { .. } => {
                self.rays(position, 0.015 * view.distance(position), colour);
            }
            LightKind::Spot {
                direction, outer, ..
            } => self.cone(position, values(direction), outer.value(), colour),
            LightKind::Directional { direction } => {
                self.arrows(position, values(direction), colour);
            }
        }
    }

    /// Rays from `position` to all sides, as long as `size`.
    fn rays(&mut self, position: [f64; 3], size: f64, colour: Colour) {
        for corner in 0..27 {
            let way = [corner % 3, corner / 3 % 3, corner / 9].map(|at| f64::from(at) - 1.0);
            if way != [0.0; 3] {
                let way = unit(way);
                let from = along(position, way, size * 0.4);
                self.line(from, along(position, way, size), colour, 2.0);
            }
        }
    }

    /// The cone that opens by `outer` degrees to each side of `direction`.
    fn cone(&mut self, tip: [f64; 3], direction: [f64; 3], outer: f64, colour: Colour) {
        const AROUND: usize = 24;
        let [aside, other] = across(direction);
        let (sin, cos) = outer.to_radians().sin_cos();
        let edge = |turn: usize| {
            let turn = std::f64::consts::TAU * turn as f64 / AROUND as f64;
            let at = along(tip, direction, cos * SHINES);
            let at = along(at, aside, turn.cos() * sin * SHINES);
            along(at, other, turn.sin() * sin * SHINES)
        };
        for turn in 0..AROUND {
            self.line(edge(turn), edge(turn + 1), colour, 2.0);
            if turn % (AROUND / 4) == 0 {
                self.line(tip, edge(turn), colour, 2.0);
            }
        }
        self.line(tip, along(tip, direction, SHINES), colour, 2.0);
    }

    /// Arrows side by side from about `position` on.
    fn arrows(&mut self, position: [f64; 3], direction: [f64; 3], colour: Colour) {
        let sides = across(direction);
        for (x, y) in [(0.0, 0.0), (0.2, 0.0), (-0.1, 0.17), (-0.1, -0.17)] {
            let begin = along(along(position, sides[0], x), sides[1], y);
            let end = along(begin, direction, SHINES);
            self.line(begin, end, colour, 2.0);
            for side in [1.0, -1.0] {
                let barb = along(along(end, direction, -0.1), sides[0], side * 0.05);
                self.line(end, barb, colour, 2.0);
            }
        }
    }

    /// The camera as the lines from its lens to the corners of its picture,
    /// with a mark on the upper edge.
    pub fn camera(&mut self, camera: &Camera, format: Format) {
        let at = position(camera);
        let [right, up, back] = camera.axes();
        let half = View::through(camera, format).half_at(CAMERA_LENGTH);
        let middle = along(at, back, -CAMERA_LENGTH);
        let point = |x: f64, y: f64| {
            let across = along(middle, right, x * half[0]);
            along(across, up, y * half[1])
        };
        let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        let corners = corners.map(|(x, y)| point(x, y));
        for (n, corner) in corners.into_iter().enumerate() {
            self.line(at, corner, CAMERA, 2.5);
            self.line(corner, corners[(n + 1) % 4], CAMERA, 2.5);
        }
        let mark = [point(-0.4, 1.1), point(0.4, 1.1), point(0.0, 1.6)];
        self.corners.extend(mark.map(|at| Corner {
            at,
            normal: back,
            colour: CAMERA,
        }));
    }
}

/// The camera `piece` of `pieces` of the way from the first of `two` keys to
/// the second.
fn between(path: &CameraPath, two: &[CameraKey], piece: usize, pieces: usize) -> Camera {
    let share = Rational::new(piece as i64, pieces as u32).ok();
    let time = share.and_then(|share| {
        let span = two[1].time.checked_sub(two[0].time)?;
        two[0].time.checked_add(span.checked_mul(share)?)
    });
    // Times too fine to be split are close enough to go straight.
    time.map_or(two[1].camera, |time| path.at(time))
}

/// From where to where the camera is drawn.
pub(super) fn camera_along(camera: &Camera) -> [[f64; 3]; 2] {
    let at = position(camera);
    let [_, _, back] = camera.axes();
    [at, along(at, back, -CAMERA_LENGTH)]
}

pub(super) fn position(camera: &Camera) -> [f64; 3] {
    values(camera.position)
}

/// The colour of the box around a Set Piece, which marks it if it is selected and
/// stands for it until it is drawn.
pub(super) fn of_box(state: &DrawState, is_selected: bool) -> Option<Colour> {
    match state {
        _ if is_selected => Some(SELECTED),
        DrawState::Drawn => None,
        DrawState::Waiting => Some(WAITING),
        DrawState::Refused(_) => Some(REFUSED),
    }
}

/// A light's `color` at its brightest. However dark it is, it is seen where it is.
fn of_light(color: Color) -> Colour {
    let colour = values(color.0).map(|part| part as f32);
    let brightest = colour.into_iter().fold(0.0, f32::max);
    match brightest > 0.0 {
        true => colour.map(|part| (part / brightest).max(0.1)),
        false => [0.3; 3],
    }
}

/// Two directions of length 1 that are square to `axis` and to each other.
fn across(axis: [f64; 3]) -> [[f64; 3]; 2] {
    let aside = unit(match axis[1].abs() > 0.9 {
        true => cross(axis, [1.0, 0.0, 0.0]),
        false => cross(axis, [0.0, 1.0, 0.0]),
    });
    [aside, cross(axis, aside)]
}

#[cfg(test)]
mod tests {
    use studio_core::Millionths;

    use super::*;
    use crate::view::Orbit;

    fn drawing() -> Drawing {
        Drawing::new(&View::outside(&Orbit::default(), 1.0))
    }

    #[test]
    fn the_person_stands_on_the_ground_and_is_1_75_metres_high() {
        let drawing = drawing();
        let heights = drawing.corners.iter().map(|corner| corner.at[1]);
        let highest = heights.clone().fold(f64::MIN, f64::max);
        let lowest = heights.fold(f64::MAX, f64::min);
        assert!((highest - 1.75).abs() < 0.01, "{highest}");
        assert!(lowest.abs() < 0.01, "{lowest}");
    }

    #[test]
    fn the_ground_has_a_line_at_every_metre() {
        let mut across: Vec<_> = (drawing().lines.iter())
            .filter(|line| line.from[0] == line.to[0])
            .map(|line| line.from[0])
            .collect();
        across.sort_by(f64::total_cmp);
        assert_eq!(across.len(), 81);
        assert!(across.windows(2).all(|two| two[1] - two[0] == 1.0));
        assert!(across.contains(&0.0));
    }

    /// The line goes through what core says, however the camera curves.
    #[test]
    fn the_path_is_drawn_through_the_cameras_that_core_gives() {
        let key = |time, x, z| CameraKey {
            time: Rational::whole(time),
            camera: Camera {
                position: [x, 1.5, z].map(|value| Millionths::new(value).unwrap()),
                ..Camera::default()
            },
        };
        let path = CameraPath::new(vec![key(0, 0.0, 4.0), key(1, 3.0, 3.0), key(4, 3.0, -2.0)]);
        let path = path.unwrap();
        let mut drawing = drawing();
        let before = drawing.lines.len();

        drawing.path(&path);

        let drawn = &drawing.lines[before..];
        assert_eq!(drawn.len(), 2 * PIECES_OF_A_SPAN);
        let half = path.at(Rational::new(1, 2).unwrap());
        assert_eq!(drawn[PIECES_OF_A_SPAN / 2].from, position(&half));
        assert_eq!(drawn.last().unwrap().to, position(&path.keys()[2].camera));
    }

    #[test]
    fn a_camera_that_stands_still_has_no_path() {
        let mut drawing = drawing();
        let before = drawing.lines.len();
        drawing.path(&CameraPath::default());
        assert_eq!(drawing.lines.len(), before);
    }
}
