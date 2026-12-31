//! The golden table for the virtual camera (spec #186): paths, times and the
//! cameras they have there, which `reference/camera.py` works out by other
//! means than the evaluator. Whatever shows or sends a camera is held to it.

use serde::Deserialize;
use studio_core::{Camera, CameraKey, CameraPath, Format, Framing, Millionths, Rational, Sensor};

#[derive(Deserialize)]
struct Table {
    paths: Vec<Path>,
    framings: Vec<Framed>,
}

#[derive(Deserialize)]
struct Path {
    what: String,
    keys: Vec<CameraKey>,
    /// Moments of the path, each with the camera there.
    samples: Vec<CameraKey>,
}

#[derive(Deserialize)]
struct Framed {
    sensor: Sensor,
    focal_length: Millionths,
    format: Format,
    framing: Framing,
}

fn table() -> Table {
    serde_json::from_str(include_str!("fixtures/camera.json")).unwrap()
}

/// Every number of a camera.
fn numbers(camera: &Camera) -> Vec<i64> {
    let lens = [
        camera.focal_length,
        camera.sensor.width,
        camera.sensor.height,
        camera.focus_distance,
    ];
    let every = camera.position.iter().chain(&camera.rotation).chain(&lens);
    let every = every.chain(camera.f_stop.iter());
    every.map(|number| number.millionths()).collect()
}

/// Whether two rows of numbers are the same but for how the last millionth
/// was rounded.
fn same(a: &[i64], b: &[i64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1)
}

#[test]
fn the_camera_is_where_the_table_says_at_every_time() {
    let mut wrong = Vec::new();
    for Path {
        what,
        keys,
        samples,
    } in table().paths
    {
        let path = CameraPath::new(keys).unwrap();
        for CameraKey { time, camera } in samples {
            let found = path.at(time);
            if !same(&numbers(&found), &numbers(&camera)) {
                wrong.push(format!("{what}, at {time} s: {found:?} is not {camera:?}"));
            }
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_picture_is_the_largest_part_of_the_sensor_of_its_shape() {
    for Framed {
        sensor,
        focal_length,
        format,
        framing,
    } in table().framings
    {
        let camera = Camera {
            sensor,
            focal_length,
            ..Camera::default()
        };
        let row = |framing: Framing| {
            let Framing {
                width,
                height,
                horizontal_view,
                vertical_view,
            } = framing;
            [width, height, horizontal_view, vertical_view].map(Millionths::millionths)
        };
        let (found, expected) = (row(camera.framing(format)), row(framing));
        assert!(
            same(&found, &expected),
            "{format:?} on {sensor:?}: {found:?} is not {expected:?}"
        );
    }
}

/// By hand: at eye height 4 m from the origin, looking at it.
#[test]
fn an_undirected_camera_stands_four_metres_from_the_origin_and_looks_at_it() {
    let path = CameraPath::default();

    let camera = path.at(Rational::whole(3));

    let [x, y, z] = camera.position.map(Millionths::value);
    assert_eq!((x, y), (0.0, 1.6));
    assert!((x * x + y * y + z * z - 16.0).abs() < 1e-5);
    let [_, _, backward] = camera.axes();
    for (from_origin, backward) in [x, y, z].into_iter().zip(backward) {
        assert!((from_origin - 4.0 * backward).abs() < 1e-5);
    }
    assert_eq!(camera.focal_length.value(), 35.0);
    assert_eq!(camera.sensor, Sensor::FULL_FRAME);
    assert_eq!(camera.focus_distance.value(), 4.0);
    assert_eq!(camera.f_stop, None);
    assert!(path.is_still() && path.keys().len() == 1);
    assert_eq!(CameraPath::new(path.keys().to_vec()).unwrap(), path);
}
