//! What is where the pointer is in the last picture of a Set, and what things stand
//! on there.

use studio_core::{Light, LightKind, ResolvedSetPiece, SetItemId};

use super::drawing::{self, SHINES};
use super::place::{bounds, placed};
use super::{DrawState, Drawn, Eye, SetRenderer};
use crate::meshes::Placed;
use crate::solid::{Ray, Solid, highest};
use crate::view::{View, along, apply, dot, inverse, length, unit, values};

/// Something in a picture that can be pointed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Camera,
    Item(SetItemId),
}

/// How much of up a surface has to face for something to stand on it.
const LEVEL: f64 = 0.5;
/// How far something that is put where there is nothing at all goes at most, in
/// metres.
const FARTHEST: f64 = 100.0;
/// By how much what touches may be out, in metres.
const TOUCHING: f64 = 1e-3;

/// Where a surface is met, and which way it faces there.
struct Met {
    far: f64,
    at: [f64; 3],
    normal: [f64; 3],
}

/// What there is of a Set Piece, in the picture and for the pointer.
struct Standing<'a> {
    piece: &'a ResolvedSetPiece,
    /// Without one it is the box that it is in.
    mesh: Option<&'a Placed>,
}

impl Standing<'_> {
    fn met(&self, ray: &Ray, near: f64) -> Option<Met> {
        let place = placed(self.piece);
        let back = inverse(&place)?;
        let own = ray.through(&back);
        let (far, normal) = match self.mesh {
            Some(placed) => {
                let solids = placed.mesh.solids();
                let hits = solids.filter_map(|solid| solid.hit(&own, near));
                hits.min_by(|(a, _), (b, _)| a.total_cmp(b))?
            }
            None => {
                let bounds = bounds(self.piece);
                let far = own.enters(bounds).filter(|far| *far >= near)?;
                (far, out_of(bounds, own.at(far)))
            }
        };
        // Across a surface is not as along it: where that is squeezed this grows.
        let normal = [0, 1, 2].map(|to| (0..3).map(|own| back[to][own] * normal[own]).sum());
        let normal = unit(normal);
        let faces = -dot(normal, ray.way).signum();
        Some(Met {
            far,
            at: ray.at(far),
            normal: normal.map(|part| part * faces),
        })
    }

    /// The corners with the least and the most x, y and z of it in the world.
    fn extent(&self) -> [[f64; 3]; 2] {
        let place = placed(self.piece);
        let mut extent = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        let mut take = |[x, y, z]: [f64; 3]| {
            let at = apply(&place, [x, y, z, 1.0]);
            for (axis, at) in at.into_iter().take(3).enumerate() {
                extent[0][axis] = extent[0][axis].min(at);
                extent[1][axis] = extent[1][axis].max(at);
            }
        };
        match self.mesh {
            Some(placed) => placed.mesh.solids().flat_map(Solid::corners).for_each(take),
            None => corners(bounds(self.piece)).for_each(&mut take),
        }
        extent
    }

    /// The highest that it is over `area`, seen from above, and no higher than
    /// `most`.
    fn highest(&self, area: [[f64; 2]; 2], most: f64) -> Option<f64> {
        let Some(mesh) = self.mesh else {
            let [from, to] = self.extent();
            let is_over = [0, 2]
                .into_iter()
                .zip(0..2)
                .all(|(axis, side)| from[axis] <= area[1][side] && to[axis] >= area[0][side]);
            return (is_over && to[1] <= most).then_some(to[1]);
        };
        let place = placed(self.piece);
        let world = |[x, y, z]: [f64; 3]| {
            let [x, y, z, _] = apply(&place, [x, y, z, 1.0]);
            [x, y, z]
        };
        let triangles = mesh.mesh.solids().flat_map(Solid::triangles);
        let heights = triangles.filter_map(|corners| highest(corners.map(world), area, most));
        heights.reduce(f64::max)
    }
}

/// The way out of the box with these corners at `at`, which is on one of its sides.
fn out_of([from, to]: [[f64; 3]; 2], at: [f64; 3]) -> [f64; 3] {
    let sides = (0..3).flat_map(|axis| {
        let [low, high] = [from, to].map(|side| (at[axis] - side[axis]).abs());
        [(low, axis, -1.0), (high, axis, 1.0)]
    });
    let mut out = [0.0; 3];
    if let Some((_, axis, way)) = sides.min_by(|(a, ..), (b, ..)| a.total_cmp(b)) {
        out[axis] = way;
    }
    out
}

fn corners([from, to]: [[f64; 3]; 2]) -> impl Iterator<Item = [f64; 3]> {
    (0..8).map(move |which| {
        [0, 1, 2].map(|axis| match which >> axis & 1 {
            0 => from[axis],
            _ => to[axis],
        })
    })
}

/// Where a light of this kind is in the view from outside. One that is nowhere is
/// shown before where the world begins, on its way there.
pub fn light_place(kind: &LightKind) -> [f64; 3] {
    const AWAY: f64 = 3.0;
    match kind {
        LightKind::Point { position } | LightKind::Spot { position, .. } => values(*position),
        LightKind::Directional { direction } => along([0.0; 3], values(*direction), -AWAY),
    }
}

/// From where to where `light` is drawn.
fn drawn_along(light: &Light) -> [[f64; 3]; 2] {
    let at = light_place(&light.settings.kind);
    match light.settings.kind {
        LightKind::Point { .. } => [at; 2],
        LightKind::Spot { direction, .. } | LightKind::Directional { direction } => {
            [at, along(at, values(direction), SHINES)]
        }
    }
}

/// Whether `point` is no farther than `reach` from the line between `ends`, all as
/// they are in the picture.
fn is_beside(point: [f64; 2], reach: [f64; 2], ends: [[f64; 2]; 2]) -> bool {
    let [[x, y], [to_x, to_y]] = ends.map(|end| [0, 1].map(|i| (end[i] - point[i]) / reach[i]));
    let (across, up) = (to_x - x, to_y - y);
    let length = across * across + up * up;
    let share = match length > 0.0 {
        true => (-(x * across + y * up) / length).clamp(0.0, 1.0),
        false => 0.0,
    };
    (x + across * share).hypot(y + up * share) <= 1.0
}

impl Drawn {
    fn pieces(&self) -> impl Iterator<Item = Standing<'_>> {
        let mut meshes = self.held.meshes.iter();
        let pieces = self.view.set.set_pieces.iter().zip(&self.pieces);
        pieces.map(move |(piece, state)| Standing {
            piece,
            // There is one for each that is drawn, in the same order.
            mesh: match state {
                DrawState::Drawn => meshes.next(),
                DrawState::Waiting | DrawState::Refused(_) => None,
            },
        })
    }

    /// The Set Piece that `ray` meets first, and where.
    fn first(&self, ray: &Ray, view: &View) -> Option<(SetItemId, Met)> {
        let met = self.pieces().filter_map(|standing| {
            let met = standing.met(ray, view.near())?;
            Some((standing.piece.piece.id, met))
        });
        met.min_by(|(_, a), (_, b)| a.far.total_cmp(&b.far))
    }

    /// The highest that there is in `area`, seen from above, up to `most`, besides
    /// what is `but`. Without anything it is the ground.
    fn floor(&self, area: [[f64; 2]; 2], most: f64, but: Option<SetItemId>) -> f64 {
        let pieces = self.pieces();
        let others = pieces.filter(|standing| Some(standing.piece.piece.id) != but);
        let heights = others.filter_map(|other| other.highest(area, most + TOUCHING));
        heights.reduce(f64::max).unwrap_or(0.0)
    }
}

/// What a box with these corners covers of the ground, a little within its edges: what
/// it only touches isn't under it.
fn footprint([from, to]: [[f64; 3]; 2]) -> [[f64; 2]; 2] {
    let sides = [0, 2].map(|axis| {
        let within = TOUCHING.min((to[axis] - from[axis]) / 4.0);
        (from[axis] + within, to[axis] - within)
    });
    [sides.map(|side| side.0), sides.map(|side| side.1)]
}

impl SetRenderer {
    /// What is nearest at `point` of the last picture, which goes from -1 to 1 to the
    /// right and up. The camera and lights, which are thin, are hit from as far
    /// away as `reach`.
    pub fn under(&self, point: [f64; 2], reach: [f64; 2]) -> Option<Target> {
        let (drawn, view) = self.last()?;
        let first = drawn.first(&view.ray(point), &view);
        let first = first.map(|(item, met)| (met.far, Target::Item(item)));
        let mut marks = Vec::new();
        if let Eye::Outside(_) = drawn.view.eye {
            let camera = drawn.view.set.camera.at(drawn.view.time);
            marks.push((Target::Camera, drawing::camera_along(&camera)));
            let lights = drawn.view.set.lights.iter();
            marks.extend(lights.map(|light| (Target::Item(light.id), drawn_along(light))));
        }
        let marks = marks.into_iter().filter_map(|(target, [from, to])| {
            let ends = [view.seen(from)?, view.seen(to)?];
            let far = view.depth(from).min(view.depth(to));
            is_beside(point, reach, ends).then_some((far, target))
        });
        let all = first.into_iter().chain(marks);
        let nearest = all.min_by(|(a, _), (b, _)| a.total_cmp(b));
        nearest.map(|(_, target)| target)
    }

    /// Where something has to be put to stand on what is at `point` of the last
    /// picture, or else on the ground. `size` are the opposite corners of its box, in
    /// its own space. What is too steep to stand on it stands before.
    pub fn standing(&self, point: [f64; 2], size: [[f64; 3]; 2]) -> Option<[f64; 3]> {
        let (drawn, view) = self.last()?;
        let ray = view.ray(point);
        let [from, to] = size;
        let [x, y, z] = match drawn.first(&ray, &view) {
            Some((_, met)) if met.normal[1] >= LEVEL => met.at,
            Some((_, met)) => {
                let [x, _, z] = met.normal;
                let level = x.hypot(z);
                let out = match level > 1e-9 {
                    true => [x / level, z / level],
                    false => [0.0; 2],
                };
                let half = [0, 2].map(|axis| (to[axis] - from[axis]) / 2.0);
                let away = out[0].abs() * half[0] + out[1].abs() * half[1];
                let at = [met.at[0] + out[0] * away, met.at[2] + out[1] * away];
                let corner = |way: f64| [at[0] + way * half[0], 0.0, at[1] + way * half[1]];
                let area = footprint([corner(-1.0), corner(1.0)]);
                [at[0], drawn.floor(area, met.at[1], None), at[1]]
            }
            None => on_the_ground(&ray),
        };
        let middle = [0, 2].map(|axis| (from[axis] + to[axis]) / 2.0);
        Some([x - middle[0], y - from[1], z - middle[1]])
    }

    /// How much higher `item`, a Set Piece in the last picture, would stand on what is
    /// below it, or else on the ground. Below 0 it would stand lower.
    pub fn to_the_floor(&self, item: SetItemId) -> Option<f64> {
        let (drawn, _) = self.last()?;
        let mut pieces = drawn.pieces();
        let standing = pieces.find(|standing| standing.piece.piece.id == item)?;
        let extent = standing.extent();
        let lowest = extent[0][1];
        Some(drawn.floor(footprint(extent), lowest, Some(item)) - lowest)
    }

    /// The last picture, and from where it was seen.
    fn last(&self) -> Option<(&Drawn, View)> {
        let (drawn, targets) = (self.drawn.as_ref()?, self.targets.as_ref()?);
        let (width, height) = (targets.texture.width(), targets.texture.height());
        let view = drawn.view.view(f64::from(width) / f64::from(height));
        Some((drawn, view))
    }
}

/// Where `ray` meets the ground, no farther than [`FARTHEST`] away.
fn on_the_ground(ray: &Ray) -> [f64; 3] {
    let [x, height, z] = ray.from;
    let [right, up, back] = ray.way;
    let way = length([right, 0.0, back]).max(1e-9);
    let far = Some(-height / up).filter(|far| *far > 0.0);
    let far = far.unwrap_or(f64::INFINITY).min(FARTHEST / way);
    [x + right * far, 0.0, z + back * far]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_hit_beside_it_and_not_past_its_ends() {
        let line = [[0.0, 0.0], [0.5, 0.0]];
        // The picture is twice as wide as high.
        let reach = [0.05, 0.1];
        for (point, is_hit) in [
            ([0.25, 0.09], true),
            ([0.25, 0.11], false),
            ([-0.04, 0.0], true),
            ([-0.06, 0.0], false),
            ([0.54, 0.0], true),
        ] {
            assert_eq!(is_beside(point, reach, line), is_hit, "{point:?}");
        }
        assert!(is_beside([0.0, 0.05], reach, [[0.0; 2]; 2]));
    }

    #[test]
    fn the_sky_is_over_the_ground_far_away() {
        let ahead = |way| {
            on_the_ground(&Ray {
                from: [0.0, 2.0, 0.0],
                way,
            })
        };
        assert_eq!(ahead([0.0, -1.0, -3.0]), [0.0, 0.0, -6.0]);
        assert_eq!(ahead([0.0, 1.0, -3.0]), [0.0, 0.0, -100.0]);
        assert_eq!(ahead([0.0, -0.001, -1.0]), [0.0, 0.0, -100.0]);
    }
}
