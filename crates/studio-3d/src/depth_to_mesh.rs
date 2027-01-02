//! The Depth to mesh Node.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Camera, CostClass, ExecCtx, ExecError, Executor, FOCAL_LENGTH_PARAM, Format, Frame,
    FrameRequest, MediaError, Millionths, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamRange,
    ParamUnit, ParamValue, PixelFormat, PortDecl, PortType, SUBJECT_DISTANCE_PARAM, Sensor, Value,
    Values,
};
use studio_render::{LENS_REACH, PictureMesh};

use crate::missing;

/// Lifts the picture on its `image` input into a mesh by the map of how near things are
/// on its `depth` input, in which white is the nearest (ADR-0024). The mesh has its
/// origin where the picture was taken from, through a lens of `focal_length`, and looks
/// down −z. What is grey halfway between the map's ends is `subject_distance` away, and
/// the furthest is `depth_ratio` times as far as the nearest. Where one thing ends before
/// another, which is more than `largest_jump` times as far away, the mesh is open.
pub const DEPTH_TO_MESH: &str = "depth_to_mesh";

const IMAGE: &str = "image";
const DEPTH: &str = "depth";
const DEPTH_RATIO_PARAM: &str = "depth_ratio";
const LARGEST_JUMP_PARAM: &str = "largest_jump";

/// As deep as most pictures of a room or a street look right from a little aside.
const DEFAULT_DEPTH_RATIO: i32 = 4;
/// A floor seen at a slant goes less far from point to point, and a thing before a wall
/// is mostly further from it.
const DEFAULT_LARGEST_JUMP: f64 = 1.05;
/// The longest lens in millimetres, and the largest distance in metres.
const LONGEST: i32 = 10_000;
const FURTHEST: i32 = 10_000;
/// A shorter lens than this, in millimetres, would see all but half the world.
const SHORTEST: f64 = 1.0;
/// The largest ratio of two distances.
const MOST_TIMES: i32 = 100;
/// The longer side of what is laid on the mesh, in pixels. GPUs take no larger ones.
const LARGEST_PICTURE: u32 = 8192;
/// How many points the mesh has along its longer side, where the map has as many.
const MOST_POINTS: u32 = 768;
/// How far apart the greys of two points may be without a jump between them, however
/// far that is: two steps of a map of 8 bits, of which there are 256 for everything in
/// the picture. Each grey is the sum of its red, green and blue.
const SMOOTH: u16 = 2 * 3;

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let times = |min| ParamRange::whole(ParamUnit::Times, min, MOST_TIMES);
    let automatic = |unit, max, zero: &str| ParamRange {
        zero: Some(zero.to_owned()),
        ..ParamRange::whole(unit, 0, max)
    };
    let jump = Millionths::new(DEFAULT_LARGEST_JUMP).expect("it is a number");
    let params = [
        (
            FOCAL_LENGTH_PARAM,
            Millionths::ZERO,
            automatic(
                ParamUnit::Millimetres,
                LONGEST,
                "as much as the camera sees",
            ),
        ),
        (
            SUBJECT_DISTANCE_PARAM,
            Millionths::ZERO,
            automatic(
                ParamUnit::Metres,
                FURTHEST,
                "as far as the camera is focused",
            ),
        ),
        (
            DEPTH_RATIO_PARAM,
            Millionths::whole(DEFAULT_DEPTH_RATIO),
            times(1),
        ),
        (LARGEST_JUMP_PARAM, jump, times(1)),
    ];
    let named = |name: &str| name.to_owned();
    let descriptor = NodeTypeDescriptor {
        id: NodeTypeId::new(DEPTH_TO_MESH),
        version: NodeVersion::Native(1),
        inputs: [IMAGE, DEPTH]
            .map(|port| PortDecl::new(port, PortType::Image))
            .into(),
        outputs: vec![PortDecl::new("media", PortType::ThreeD)],
        params: params
            .iter()
            .map(|(name, value, _)| (named(name), ParamValue::Number(*value)))
            .collect(),
        ordered_params: Vec::new(),
        ranges: params
            .into_iter()
            .map(|(name, _, range)| (named(name), range))
            .collect::<BTreeMap<_, _>>(),
        added_params: BTreeSet::new(),
        reads_set: false,
        cost: CostClass::Cheap,
        capability: None,
    };
    (descriptor, Arc::new(DepthToMesh))
}

struct DepthToMesh;

impl Executor for DepthToMesh {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let number = |name: &str| match ctx.param(name) {
            Some(ParamValue::Number(number)) => Ok(number.value()),
            _ => Err(missing(DEPTH_TO_MESH, name)),
        };
        let lift = Lift {
            focal_length: number(FOCAL_LENGTH_PARAM)?,
            subject_distance: number(SUBJECT_DISTANCE_PARAM)?,
            depth_ratio: number(DEPTH_RATIO_PARAM)?,
            largest_jump: number(LARGEST_JUMP_PARAM)?,
        };
        let picture = read_picture(ctx, inputs, IMAGE)?;
        let depth = read_picture(ctx, inputs, DEPTH)?;
        let (shape, map_shape) = (size(&picture)?, size(&depth)?);
        if !map_shape.is_about(shape) {
            let pixels = |size: Format| format!("{}×{}", size.width(), size.height());
            let (map, image) = (pixels(map_shape), pixels(shape));
            return Err(ExecError::failed(format!(
                "its {DEPTH} image is {map} and its {IMAGE} is {image}, which is another shape: \
                 they have to show the same"
            )));
        }
        let map = DepthMap::of(&depth);
        lift.check(&map)?;
        let mesh = lift.mesh(shape, &map, &|| ctx.is_cancelled())?;
        if mesh.triangles.is_empty() {
            return Err(ExecError::failed(format!(
                "nothing is left of the mesh: every part of it spans a jump in depth of more than \
                 {} times",
                lift.largest_jump
            )));
        }
        let glb = mesh.glb(&picture);
        let glb = glb.map_err(|why| ExecError::failed(format!("can't write the mesh: {why}")))?;
        let media = ctx.make_three_d(&glb)?;
        Ok([("media".to_owned(), Value::Media(media))].into())
    }
}

/// The picture on the input `port`.
fn read_picture(ctx: &ExecCtx<'_>, inputs: &Values, port: &str) -> Result<Frame, ExecError> {
    if ctx.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    let media = inputs.get(port).and_then(Value::as_media);
    let media = media.ok_or_else(|| missing(DEPTH_TO_MESH, port))?;
    let request = FrameRequest {
        max_size: Some((LARGEST_PICTURE, LARGEST_PICTURE)),
        ..FrameRequest::new(PixelFormat::Rgb8)
    };
    let file = ctx.file(&media.blob);
    let frame = ctx.media_reader().open(&file, request);
    let frame = frame.and_then(|mut frames| frames.next_frame());
    let unread = |why: MediaError| ExecError::failed(format!("can't read its {port}: {why}"));
    let frame = frame.map_err(unread)?;
    frame.ok_or_else(|| ExecError::failed(format!("there is no picture in its {port}")))
}

fn size(picture: &Frame) -> Result<Format, ExecError> {
    let size = Format::new(picture.width, picture.height);
    size.map_err(|why| ExecError::failed(why.to_string()))
}

/// How near everything in a picture is, as greys.
struct DepthMap {
    width: u32,
    height: u32,
    greys: Vec<u16>,
    /// The darkest and the lightest of them.
    ends: [u16; 2],
}

impl DepthMap {
    fn of(picture: &Frame) -> DepthMap {
        let pixels = picture.data.chunks_exact(3);
        let greys = pixels.map(|rgb| rgb.iter().copied().map(u16::from).sum());
        DepthMap::new(picture.width, picture.height, greys.collect())
    }

    fn new(width: u32, height: u32, greys: Vec<u16>) -> DepthMap {
        let ends = greys.iter().fold([u16::MAX, 0], |[dark, light], grey| {
            [dark.min(*grey), light.max(*grey)]
        });
        DepthMap {
            width,
            height,
            greys,
            ends,
        }
    }

    /// The grey at `u`, `v`, which go from 0 to 1 across the map and down it. Greys
    /// aren't mixed, as there is nothing halfway between a thing and what is behind it.
    fn grey(&self, [u, v]: [f64; 2]) -> u16 {
        let at = |share: f64, size: u32| ((share * f64::from(size)) as u32).min(size - 1) as usize;
        self.greys[at(v, self.height) * self.width as usize + at(u, self.width)]
    }

    /// How near `grey` is: 0 for the furthest that is in the map, and 1 for the nearest.
    fn nearness(&self, grey: u16) -> f64 {
        let [dark, light] = self.ends.map(f64::from);
        if dark == light {
            return 0.5;
        }
        (f64::from(grey) - dark) / (light - dark)
    }
}

/// What the Node is asked for.
struct Lift {
    focal_length: f64,
    subject_distance: f64,
    depth_ratio: f64,
    largest_jump: f64,
}

/// One point of a mesh, before it is known which others it goes with.
struct Point {
    /// Where it is in the picture.
    uv: [f64; 2],
    grey: u16,
    distance: f64,
}

impl Lift {
    /// How far away, along the view, something of a `nearness` is. As in the maps
    /// that Render Set and depth Models make, what is even in a map is one over this.
    fn distance(&self, nearness: f64) -> f64 {
        let furthest = self.subject_distance * (self.depth_ratio + 1.0) / 2.0;
        furthest / (1.0 + (self.depth_ratio - 1.0) * nearness)
    }

    /// Whether a camera with the same lens could see all of `map`.
    fn check(&self, map: &DepthMap) -> Result<(), ExecError> {
        if self.focal_length < SHORTEST {
            return Err(ExecError::failed(format!(
                "a lens of {} mm is too short: {FOCAL_LENGTH_PARAM} has to be {SHORTEST} mm or more",
                self.focal_length
            )));
        }
        let [furthest, nearest] = map.ends.map(|grey| self.distance(map.nearness(grey)));
        let (near, far) = LENS_REACH;
        if nearest < near || furthest > far {
            return Err(ExecError::failed(format!(
                "the picture would go from {nearest:.3} m to {furthest:.0} m away, and a camera \
                 sees what is {near} m to {far} m away: change {SUBJECT_DISTANCE_PARAM}, which is \
                 {} m, or {DEPTH_RATIO_PARAM}",
                self.subject_distance
            )));
        }
        Ok(())
    }

    /// A mesh of a picture of `shape`. Each of its points is somewhere in the picture,
    /// moved away from the lens as far as `map` says.
    fn mesh(
        &self,
        shape: Format,
        map: &DepthMap,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<PictureMesh, ExecError> {
        let lens = Camera {
            focal_length: Millionths::new(self.focal_length).unwrap_or(Millionths::MAX),
            sensor: Sensor::FULL_FRAME,
            ..Camera::default()
        };
        // How wide and tall a picture is at a distance of 1.
        let [width, height] = lens.framed(shape).map(|side| side / self.focal_length);
        let (columns, rows) = grid(map.width, map.height);
        let mut points = Vec::new();
        for row in 0..rows {
            if is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            points
                .extend((0..columns).map(|column| self.point(map, (column, columns), (row, rows))));
        }
        let mut triangles = Vec::new();
        for row in 1..rows {
            if is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let cells = (1..columns).flat_map(|column| {
                let [above, below] = [row - 1, row].map(|row| row * columns + column);
                [[above - 1, below - 1, below], [above - 1, below, above]]
            });
            let is_whole =
                |corners: &[u32; 3]| self.is_whole(corners.map(|corner| &points[corner as usize]));
            triangles.extend(cells.filter(is_whole));
        }
        let positions = points.iter().map(|point| {
            let [u, v] = point.uv;
            let ray = [(u - 0.5) * width, (0.5 - v) * height, -1.0];
            ray.map(|axis| (axis * point.distance) as f32)
        });
        Ok(PictureMesh {
            positions: positions.collect(),
            uvs: points
                .iter()
                .map(|point| point.uv.map(|share| share as f32))
                .collect(),
            triangles,
        })
    }

    /// The point in one of the columns and one of the rows, each of which is given with
    /// how many there are. It is as far as the middle of what it stands for.
    fn point(&self, map: &DepthMap, column: (u32, u32), row: (u32, u32)) -> Point {
        let middle = |(at, of): (u32, u32)| (f64::from(at) + 0.5) / f64::from(of);
        let grey = map.grey([column, row].map(middle));
        // The outermost ones are moved out to the picture's edges.
        let moved = |(at, of): (u32, u32)| match at {
            0 => 0.0,
            at if at == of - 1 => 1.0,
            at => middle((at, of)),
        };
        Point {
            uv: [column, row].map(moved),
            grey,
            distance: self.distance(map.nearness(grey)),
        }
    }

    /// Whether a triangle with these `corners` is of one thing, and not between two.
    fn is_whole(&self, corners: [&Point; 3]) -> bool {
        let [darkest, lightest] = [u16::min, u16::max].map(|further| {
            let greys = corners.map(|corner| corner.grey);
            further(further(greys[0], greys[1]), greys[2])
        });
        let [nearest, furthest] = [f64::min, f64::max].map(|further| {
            let distances = corners.map(|corner| corner.distance);
            further(further(distances[0], distances[1]), distances[2])
        });
        lightest - darkest <= SMOOTH || furthest <= nearest * self.largest_jump
    }
}

/// How many points a mesh has across and down, for a map of `width` by `height` pixels.
fn grid(width: u32, height: u32) -> (u32, u32) {
    let longer = width.max(height);
    let fewer = f64::from(MOST_POINTS.min(longer)) / f64::from(longer);
    let points = |side: u32| ((f64::from(side) * fewer).round() as u32).max(2);
    (points(width), points(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFT: Lift = Lift {
        focal_length: 36.0,
        subject_distance: 4.0,
        depth_ratio: 4.0,
        largest_jump: 1.05,
    };

    fn mesh(lift: &Lift, (width, height): (u32, u32), greys: &[u16]) -> PictureMesh {
        let map = DepthMap::new(width, height, greys.to_vec());
        let shape = Format::new(width, height).unwrap();
        lift.mesh(shape, &map, &|| false).unwrap()
    }

    /// How far away along the view each point is.
    fn distances(mesh: &PictureMesh) -> Vec<f32> {
        mesh.positions.iter().map(|[.., z]| -z).collect()
    }

    fn assert_near(numbers: &[f32], expected: &[f32]) {
        assert_eq!(numbers.len(), expected.len(), "{numbers:?}");
        for (number, expected) in numbers.iter().zip(expected) {
            assert!((number - expected).abs() < 1e-5, "{numbers:?}");
        }
    }

    #[test]
    fn halfway_between_the_ends_of_the_map_is_as_far_as_the_subject() {
        // Only the range that is in the map counts, and not how light it is.
        let lifted = mesh(&LIFT, (3, 2), &[100, 150, 200, 100, 150, 200]);
        assert_near(&distances(&lifted), &[10.0, 4.0, 2.5, 10.0, 4.0, 2.5]);
    }

    #[test]
    fn a_map_of_one_grey_is_a_flat_picture_as_far_as_the_subject() {
        let lifted = mesh(&LIFT, (3, 2), &[7; 6]);
        assert_near(&distances(&lifted), &[4.0; 6]);
        assert_eq!(lifted.triangles.len(), 4);
        // As wide as the sensor is long, so at 4 m it frames 4 m by 4 m · 2/3.
        assert_near(&lifted.positions[0], &[-2.0, 4.0 / 3.0, -4.0]);
        assert_near(&lifted.positions[5], &[2.0, -4.0 / 3.0, -4.0]);
        assert_eq!(lifted.uvs[0], [0.0, 0.0]);
        assert_eq!(lifted.uvs[5], [1.0, 1.0]);
    }

    #[test]
    fn a_tall_picture_is_framed_by_the_height_of_the_sensor() {
        let lifted = mesh(&LIFT, (2, 4), &[7; 8]);
        // 24 mm behind a 36 mm lens, at 4 m.
        assert_near(&lifted.positions[0], &[-2.0 / 3.0, 4.0 / 3.0, -4.0]);
    }

    #[test]
    fn every_triangle_faces_where_the_picture_was_taken_from() {
        let lifted = mesh(&LIFT, (4, 3), &[7; 12]);
        for triangle in &lifted.triangles {
            let [a, b, c] = triangle.map(|corner| lifted.positions[corner as usize]);
            let turned = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            assert!(turned > 0.0, "{triangle:?}");
        }
    }

    #[test]
    fn what_spans_a_jump_is_left_open() {
        let greys = [0, 0, 255, 255, 0, 0, 255, 255];
        let lifted = mesh(&LIFT, (4, 2), &greys);
        // One cell of each side, and not the one between them.
        assert_eq!(
            lifted.triangles,
            [[0, 4, 5], [0, 5, 1], [2, 6, 7], [2, 7, 3]]
        );
        let closed = Lift {
            largest_jump: 4.0,
            ..LIFT
        };
        assert_eq!(mesh(&closed, (4, 2), &greys).triangles.len(), 6);
    }

    /// A map has few greys, so what is even in the world goes in steps there.
    #[test]
    fn a_slope_stays_whole_however_deep_the_picture_is() {
        let deep = Lift {
            depth_ratio: 30.0,
            ..LIFT
        };
        let slope = |greys: u16| Vec::from_iter((0..greys).flat_map(|grey| [grey * 3; 2]));
        for (lift, greys) in [(&deep, 256), (&LIFT, 50)] {
            let lifted = mesh(lift, (2, u32::from(greys)), &slope(greys));
            assert_eq!(lifted.triangles.len(), 2 * (usize::from(greys) - 1));
        }
    }

    #[test]
    fn what_no_camera_sees_is_refused() {
        let map = DepthMap::new(2, 1, vec![0, 765]);
        let why = |lift: Lift| match lift.check(&map) {
            Err(ExecError::Failed { reason, .. }) => reason,
            other => panic!("expected a failure, got {other:?}"),
        };
        assert!(LIFT.check(&map).is_ok());
        let far = Lift {
            subject_distance: 8_000.0,
            ..LIFT
        };
        assert!(why(far).contains("20000 m"));
        let near = Lift {
            subject_distance: 0.04,
            ..LIFT
        };
        assert!(why(near).contains("0.025 m"));
        let short = Lift {
            focal_length: 0.1,
            ..LIFT
        };
        assert!(why(short).contains("0.1 mm"));
    }

    #[test]
    fn a_large_map_gives_no_more_points_than_are_of_use() {
        assert_eq!(grid(1920, 1080), (768, 432));
        assert_eq!(grid(1080, 1920), (432, 768));
        assert_eq!(grid(64, 36), (64, 36));
        assert_eq!(grid(4000, 1), (768, 2));
    }
}
