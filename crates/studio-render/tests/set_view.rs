//! Ticket #192: a Set is drawn on the shared device by its Camera Path and
//! core's evaluator. No GPU is needed: `studio-render` falls back to a
//! software one.

use serde::Deserialize;
use studio_core::{
    Camera, CameraKey, CameraPath, Format, Frame, Framing, Millionths, Rational, ResolvedSet,
    Sensor,
};
use studio_render::{Eye, Orbit, SetRenderer, SetView, View};

#[derive(Deserialize)]
struct Golden {
    framings: Vec<Framed>,
}

#[derive(Deserialize)]
struct Framed {
    sensor: Sensor,
    focal_length: Millionths,
    format: Format,
    framing: Framing,
}

/// What core's evaluator is tested against, worked out by another program.
fn framings() -> Vec<Framed> {
    let table = include_str!("../../studio-core/tests/fixtures/camera.json");
    serde_json::from_str::<Golden>(table).unwrap().framings
}

/// A point `distance` before `camera`, as far to its right and above it as
/// the angles, in degrees, say.
fn at_an_angle(camera: &Camera, right: f64, up: f64, distance: f64) -> [f64; 3] {
    let axes = camera.axes();
    let across = [right, up].map(|angle| distance * angle.to_radians().tan());
    std::array::from_fn(|i| {
        camera.position[i].value() + axes[0][i] * across[0] + axes[1][i] * across[1]
            - axes[2][i] * distance
    })
}

/// The lens view ends exactly where the picture that Providers are told of
/// ends, for every shape of sensor and picture in the table.
#[test]
fn the_lens_view_takes_in_what_the_golden_table_says() {
    for framed in framings() {
        let camera = Camera {
            sensor: framed.sensor,
            focal_length: framed.focal_length,
            ..Camera::default()
        };
        let view = View::through(&camera, framed.format);
        let half = [framed.framing.horizontal_view, framed.framing.vertical_view];
        let half = half.map(|angle| angle.value() / 2.0);
        for (right, up) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 1.0), (1.0, -1.0)] {
            for distance in [0.5, 4.0, 300.0] {
                let point = at_an_angle(&camera, right * half[0], up * half[1], distance);
                let seen = view.seen(point).expect("it is in front of the camera");
                let off = (seen[0] - right).abs().max((seen[1] - up).abs());
                // The table is in millionths of a degree.
                assert!(
                    off < 1e-5,
                    "{:?}: {seen:?} is not {right}, {up}",
                    framed.format
                );
            }
        }
    }
}

fn format(width: u32, height: u32) -> Format {
    Format::new(width, height).unwrap()
}

fn lens(camera: CameraPath, format: Format) -> SetView {
    SetView {
        set: ResolvedSet {
            camera,
            ..ResolvedSet::default()
        },
        time: Rational::ZERO,
        format,
        eye: Eye::Lens,
    }
}

/// The colour of the pixel where `seen` is.
fn pixel(frame: &Frame, seen: [f64; 2]) -> [u8; 3] {
    let x = ((seen[0] + 1.0) / 2.0 * f64::from(frame.width)) as u32;
    let y = ((1.0 - seen[1]) / 2.0 * f64::from(frame.height)) as u32;
    let at = ((y * frame.width + x) * 4) as usize;
    frame.data[at..at + 3].try_into().unwrap()
}

fn drawn(renderer: &mut SetRenderer, view: &SetView, size: (u32, u32)) -> Frame {
    renderer.draw(view, size, |_| None).unwrap();
    renderer.read_back().unwrap()
}

/// Whether it is the colour of the person, who is warmer than the ground.
fn is_the_person([r, g, b]: [u8; 3]) -> bool {
    r > g && g > b && r > 80
}

const CHEST: [f64; 3] = [0.0, 1.28, 0.12];
const KNEE: [f64; 3] = [0.10, 0.5, 0.07];

#[test]
fn the_lens_view_shows_the_person_where_the_camera_has_them() {
    let mut renderer = SetRenderer::new(|| ()).unwrap();
    for (width, height) in [(320, 180), (180, 320), (200, 200)] {
        let view = lens(CameraPath::default(), format(width, height));
        let frame = drawn(&mut renderer, &view, (width, height));
        assert_eq!((frame.width, frame.height), (width, height));

        let knee = View::through(&Camera::default(), view.format).seen(KNEE);
        assert!(is_the_person(pixel(&frame, knee.unwrap())));
        // Nobody is beside them, and nothing is in the way of the lens.
        for side in [-0.95, 0.95] {
            let empty = pixel(&frame, [side, 0.95]);
            assert!(!is_the_person(empty), "{empty:?}");
        }
    }
}

/// A camera that passes the person has them go out of the picture.
#[test]
fn the_lens_view_follows_the_camera_through_time() {
    let key = |time, x| CameraKey {
        time: Rational::whole(time),
        camera: Camera {
            position: [x, 1.6, 3.7].map(|value| Millionths::new(value).unwrap()),
            rotation: [0.0, 0.0, 0.0, 1.0].map(|value| Millionths::new(value).unwrap()),
            ..Camera::default()
        },
    };
    let camera = CameraPath::new(vec![key(0, 0.0), key(2, 20.0)]).unwrap();
    let mut renderer = SetRenderer::new(|| ()).unwrap();
    let mut view = lens(camera.clone(), format(320, 180));
    let mut person_at = |time| {
        view.time = time;
        let frame = drawn(&mut renderer, &view, (320, 180));
        frame
            .data
            .chunks_exact(4)
            .any(|p| is_the_person([p[0], p[1], p[2]]))
    };
    assert!(person_at(Rational::ZERO));
    assert!(!person_at(Rational::whole(1)));
    assert!(!person_at(Rational::whole(2)));
}

/// Whether anything of `is` is within a few pixels of `seen`.
fn is_near(frame: &Frame, seen: [f64; 2], is: fn([u8; 3]) -> bool) -> bool {
    let step = 2.0 / f64::from(frame.width);
    let around = (-9..=9).flat_map(|x| (-9..=9).map(move |y| (f64::from(x), f64::from(y))));
    let mut around = around.map(|(x, y)| [seen[0] + x * step, seen[1] + y * step]);
    around.any(|seen| is(pixel(frame, seen)))
}

#[test]
fn the_view_from_outside_has_the_camera_its_path_and_its_keys() {
    let is_camera = |[r, g, b]: [u8; 3]| r > 200 && g > 120 && b < 140;
    let is_path = |[r, g, b]: [u8; 3]| b > 140 && g > 120 && r < 110;
    let key = |time, position: [f64; 3]| CameraKey {
        time: Rational::whole(time),
        camera: Camera {
            position: position.map(|value| Millionths::new(value).unwrap()),
            ..Camera::default()
        },
    };
    let camera = CameraPath::new(vec![
        key(0, [-2.0, 1.5, 3.0]),
        key(1, [0.0, 2.0, 4.0]),
        key(2, [2.0, 1.5, 3.0]),
    ]);
    let camera = camera.unwrap();
    let mut renderer = SetRenderer::new(|| ()).unwrap();
    let (width, height) = (480, 360);
    let mut view = SetView {
        set: ResolvedSet {
            camera: camera.clone(),
            ..ResolvedSet::default()
        },
        time: Rational::ZERO,
        format: format(1920, 1080),
        eye: Eye::Outside(Orbit::default()),
    };
    let seen = |view: &SetView, point| {
        let aspect = f64::from(width) / f64::from(height);
        view.view(aspect).seen(point).unwrap()
    };
    let at = |time: Rational| camera.at(time).position.map(Millionths::value);

    for tenth in 0..=20 {
        view.time = Rational::new(tenth, 10).unwrap();
        let frame = drawn(&mut renderer, &view, (width, height));
        assert!(
            is_near(&frame, seen(&view, at(view.time)), is_camera),
            "{tenth}"
        );
        // It covers what is near it.
        for other in (0..=20).filter(|other| (other - tenth).abs() > 5) {
            let on_the_path = seen(&view, at(Rational::new(other, 10).unwrap()));
            assert!(is_near(&frame, on_the_path, is_path), "{other} at {tenth}");
        }
        assert!(is_near(&frame, seen(&view, CHEST), is_the_person));
    }
}

#[test]
fn what_is_drawn_again_unchanged_stays_the_same_texture() {
    let mut renderer = SetRenderer::new(|| ()).unwrap();
    let view = lens(CameraPath::default(), format(64, 64));
    let first = renderer.draw(&view, (64, 64), |_| None).unwrap().clone();
    assert!(*renderer.draw(&view, (64, 64), |_| None).unwrap() == first);
    let from_outside = SetView {
        eye: Eye::Outside(Orbit::default()),
        ..view.clone()
    };
    assert!(*renderer.draw(&from_outside, (64, 64), |_| None).unwrap() == first);
    assert!(*renderer.draw(&from_outside, (80, 64), |_| None).unwrap() != first);
    assert!(renderer.draw(&view, (0, 64), |_| None).is_err());
}
