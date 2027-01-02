//! The Depth to mesh Node.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use studio_core::{
    Camera, CostClass, ExecCtx, ExecError, Executor, FOCAL_LENGTH_PARAM, Format, Frame,
    FrameRequest, MediaError, Millionths, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamRange,
    ParamUnit, ParamValue, PixelFormat, PortDecl, PortType, SUBJECT_DISTANCE_PARAM, Sensor, Value,
    Values,
};
use studio_render::PictureMesh;

/// Lifts the picture on its `image` input into a mesh by the map of how near things are
/// on its `depth` input, in which white is the nearest (ADR-0024). The mesh has its
/// origin where the picture was taken from, through a lens of `focal_length`, and looks
/// down −z. What is grey halfway between the map's ends is `subject_distance` away, and
/// the furthest is `depth_ratio` times as far as the nearest. What spans more than
/// `largest_jump` times its own distance is left open.
pub const DEPTH_TO_MESH: &str = "depth_to_mesh";

const IMAGE: &str = "image";
const DEPTH: &str = "depth";
const DEPTH_RATIO_PARAM: &str = "depth_ratio";
const LARGEST_JUMP_PARAM: &str = "largest_jump";

/// The longest lens and the largest distance that may be asked for.
const LONGEST: i32 = 10_000;
const FURTHEST: i32 = 10_000;
/// The largest ratio of two distances.
const MOST_TIMES: i32 = 100;
/// The longer side of what is laid on the mesh, in pixels. GPUs take no larger ones.
const LARGEST_PICTURE: u32 = 8192;
/// How many points the mesh has along its longer side, where the map has as many.
const MOST_POINTS: u32 = 768;

pub(crate) fn node_type() -> (NodeTypeDescriptor, Arc<dyn Executor>) {
    let times = |min| ParamRange::whole(ParamUnit::Times, min, MOST_TIMES);
    let automatic = |unit, max, zero: &str| ParamRange {
        zero: Some(zero.to_owned()),
        ..ParamRange::whole(unit, 0, max)
    };
    let jump = Millionths::new(1.05).expect("it is a number");
    let params = [
        (
            FOCAL_LENGTH_PARAM,
            Millionths::ZERO,
            automatic(ParamUnit::Millimetres, LONGEST, "the lens of the camera"),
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
        (DEPTH_RATIO_PARAM, Millionths::whole(4), times(1)),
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
            _ => Err(missing(name)),
        };
        let lift = Lift {
            focal_length: number(FOCAL_LENGTH_PARAM)?,
            subject_distance: number(SUBJECT_DISTANCE_PARAM)?,
            depth_ratio: number(DEPTH_RATIO_PARAM)?,
            largest_jump: number(LARGEST_JUMP_PARAM)?,
        };
        let picture = look_at(ctx, inputs, IMAGE)?;
        let depth = look_at(ctx, inputs, DEPTH)?;
        let (shape, map_shape) = (size(&picture)?, size(&depth)?);
        if !map_shape.is_about(shape) {
            let pixels = |size: Format| format!("{}×{}", size.width(), size.height());
            let (map, image) = (pixels(map_shape), pixels(shape));
            return Err(ExecError::failed(format!(
                "its {DEPTH} image is {map} and its {IMAGE} is {image}, which is another shape: \
                 they have to show the same"
            )));
        }
        let map = Map::of(&depth);
        let mesh = lift.mesh(shape, &map, &|| ctx.is_cancelled())?;
        if mesh.triangles.is_empty() {
            return Err(ExecError::failed(format!(
                "nothing is left of the mesh: every part of it spans a jump in depth of more than \
                 {} times",
                lift.largest_jump
            )));
        }
        let glb = mesh.glb((picture.width, picture.height), &picture.data);
        let glb = glb.map_err(|why| ExecError::failed(format!("can't write the mesh: {why}")))?;
        let media = ctx.make_three_d(&glb)?;
        Ok([("media".to_owned(), Value::Media(media))].into())
    }
}

/// The picture on the input `port`.
fn look_at(ctx: &ExecCtx<'_>, inputs: &Values, port: &str) -> Result<Frame, ExecError> {
    if ctx.is_cancelled() {
        return Err(ExecError::Cancelled);
    }
    let media = inputs.get(port).and_then(Value::as_media);
    let media = media.ok_or_else(|| missing(port))?;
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

fn missing(what: &str) -> ExecError {
    ExecError::failed(format!("the {DEPTH_TO_MESH} Node has no {what}"))
}

/// How near everything in a picture is, as greys.
struct Map {
    width: u32,
    height: u32,
    greys: Vec<u16>,
    /// The darkest and the lightest of them.
    ends: [u16; 2],
}

impl Map {
    fn of(picture: &Frame) -> Map {
        let pixels = picture.data.chunks_exact(3);
        let greys = pixels.map(|rgb| rgb.iter().copied().map(u16::from).sum());
        Map::new(picture.width, picture.height, greys.collect())
    }

    fn new(width: u32, height: u32, greys: Vec<u16>) -> Map {
        let ends = greys.iter().fold([u16::MAX, 0], |[dark, light], grey| {
            [dark.min(*grey), light.max(*grey)]
        });
        Map {
            width,
            height,
            greys,
            ends,
        }
    }

    /// How near it is at `u`, `v`, which go from 0 to 1 across the map and down it. 0 is
    /// the furthest that is in it and 1 the nearest. Greys aren't mixed, as there is
    /// nothing halfway between a thing and what is behind it.
    fn nearness(&self, [u, v]: [f64; 2]) -> f64 {
        let at = |share: f64, size: u32| ((share * f64::from(size)) as u32).min(size - 1) as usize;
        let pixel = at(v, self.height) * self.width as usize + at(u, self.width);
        let [dark, light] = self.ends.map(f64::from);
        if dark == light {
            return 0.5;
        }
        (f64::from(self.greys[pixel]) - dark) / (light - dark)
    }
}

/// What the Node is asked for.
struct Lift {
    focal_length: f64,
    subject_distance: f64,
    depth_ratio: f64,
    largest_jump: f64,
}

impl Lift {
    /// How far away, along the view, something of a `nearness` is. As in the maps
    /// that Render Set and depth Models make, what is even in a map is one over this.
    fn distance(&self, nearness: f64) -> f64 {
        let furthest = self.subject_distance * (self.depth_ratio + 1.0) / 2.0;
        furthest / (1.0 + (self.depth_ratio - 1.0) * nearness)
    }

    /// A mesh of a picture of `shape`. Each of its points is a place in the picture,
    /// moved away from the lens as far as `map` says.
    fn mesh(
        &self,
        shape: Format,
        map: &Map,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<PictureMesh, ExecError> {
        let lens = Camera {
            focal_length: Millionths::new(self.focal_length).unwrap_or(Millionths::MAX),
            sensor: Sensor::FULL_FRAME,
            ..Camera::default()
        };
        // How wide and tall a picture is at a distance of 1.
        let [width, height] = lens.framed(shape).map(|side| side / self.focal_length);
        let (columns, rows) = points(map.width, map.height);
        let mut mesh = PictureMesh {
            positions: Vec::new(),
            places: Vec::new(),
            triangles: Vec::new(),
        };
        let mut distances = Vec::new();
        for row in 0..rows {
            if is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            for column in 0..columns {
                let middle = [(column, columns), (row, rows)]
                    .map(|(at, of)| (f64::from(at) + 0.5) / f64::from(of));
                let distance = self.distance(map.nearness(middle));
                // The outermost ones are moved out to the picture's edges.
                let [u, v] = [(column, columns, middle[0]), (row, rows, middle[1])].map(
                    |(at, of, middle)| match at {
                        0 => 0.0,
                        at if at == of - 1 => 1.0,
                        _ => middle,
                    },
                );
                let (x, y) = ((u - 0.5) * width, (0.5 - v) * height);
                mesh.positions
                    .push([x, y, -1.0].map(|axis| (axis * distance) as f32));
                mesh.places.push([u, v].map(|share| share as f32));
                distances.push(distance);
            }
        }
        for row in 1..rows {
            if is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            for column in 1..columns {
                let [above, below] = [row - 1, row].map(|row| row * columns + column);
                let halves = [[above - 1, below - 1, below], [above - 1, below, above]];
                let whole = halves.into_iter().filter(|corners| {
                    let corners = corners.map(|corner| distances[corner as usize]);
                    let nearest = corners.into_iter().fold(f64::INFINITY, f64::min);
                    let furthest = corners.into_iter().fold(0.0, f64::max);
                    furthest <= nearest * self.largest_jump
                });
                mesh.triangles.extend(whole);
            }
        }
        Ok(mesh)
    }
}

/// How many points a mesh has across and down, for a map of `width` by `height` pixels.
fn points(width: u32, height: u32) -> (u32, u32) {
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
        let map = Map::new(width, height, greys.to_vec());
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
        assert_eq!(lifted.places[0], [0.0, 0.0]);
        assert_eq!(lifted.places[5], [1.0, 1.0]);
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

    #[test]
    fn a_large_map_gives_no_more_points_than_are_of_use() {
        assert_eq!(points(1920, 1080), (768, 432));
        assert_eq!(points(1080, 1920), (432, 768));
        assert_eq!(points(64, 36), (64, 36));
        assert_eq!(points(4000, 1), (768, 2));
    }
}
