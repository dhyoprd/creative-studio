//! Camera Moves (spec #186): written into a Camera Path as keys, and read
//! back from one, by known answers.

use studio_core::{
    Camera, CameraKey, CameraMove, CameraPath, CameraProblem, Millionths, MoveDirection, Rational,
    Sensor, Unexpressed,
};

use MoveDirection::*;

fn number(value: f64) -> Millionths {
    Millionths::new(value).unwrap()
}

fn time(seconds: f64) -> Rational {
    Rational::new((seconds * 1000.0).round() as i64, 1000).unwrap()
}

fn a(direction: MoveDirection, amount: f64, start: f64, end: f64) -> CameraMove {
    CameraMove {
        direction,
        amount: number(amount),
        start: time(start),
        end: time(end),
    }
}

/// A camera at the world's origin that looks down −Z, with Y up.
fn level() -> CameraPath {
    let camera = Camera {
        position: [Millionths::ZERO; 3],
        rotation: [0.0, 0.0, 0.0, 1.0].map(number),
        ..Camera::default()
    };
    let time = Rational::ZERO;
    CameraPath::new(vec![CameraKey { time, camera }]).unwrap()
}

fn after(moves: &[CameraMove]) -> CameraPath {
    level().with_moves(moves).unwrap()
}

fn position(path: &CameraPath, at: f64) -> [f64; 3] {
    path.at(time(at)).position.map(Millionths::value)
}

/// Which way the camera looks.
fn looks(path: &CameraPath, at: f64) -> [f64; 3] {
    path.at(time(at)).axes()[2].map(|x| -x)
}

fn lens(path: &CameraPath, at: f64) -> f64 {
    path.at(time(at)).focal_length.value()
}

#[track_caller]
fn assert_near(found: [f64; 3], expected: [f64; 3]) {
    let is_near = found
        .iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 1e-4);
    assert!(is_near, "{found:?} is not {expected:?}");
}

/// Where each turn takes the camera, by hand: it looks down −Z at first, with
/// +X to its right and +Y above it.
#[test]
fn each_turn_goes_the_way_its_name_says() {
    let (sine, cosine) = (0.5, 0.75_f64.sqrt());
    for (direction, expected) in [
        (PanLeft, [-sine, 0.0, -cosine]),
        (PanRight, [sine, 0.0, -cosine]),
        (TiltUp, [0.0, sine, -cosine]),
        (TiltDown, [0.0, -sine, -cosine]),
        (RollClockwise, [0.0, 0.0, -1.0]),
        (RollCounterclockwise, [0.0, 0.0, -1.0]),
    ] {
        let path = after(&[a(direction, 30.0, 0.0, 2.0)]);

        assert_near(looks(&path, 2.0), expected);
        assert_near(position(&path, 2.0), [0.0; 3]);
        assert_eq!(lens(&path, 2.0), 35.0);
    }
    // Rolled clockwise, its top leans to its right.
    let up = |direction| after(&[a(direction, 30.0, 0.0, 2.0)]).at(time(2.0)).axes()[1];
    assert_near(up(RollClockwise), [sine, cosine, 0.0]);
    assert_near(up(RollCounterclockwise), [-sine, cosine, 0.0]);
}

#[test]
fn each_move_through_space_goes_the_way_its_name_says_and_turns_nothing() {
    for (direction, expected) in [
        (DollyIn, [0.0, 0.0, -3.0]),
        (DollyOut, [0.0, 0.0, 3.0]),
        (TruckLeft, [-3.0, 0.0, 0.0]),
        (TruckRight, [3.0, 0.0, 0.0]),
        (PedestalUp, [0.0, 3.0, 0.0]),
        (PedestalDown, [0.0, -3.0, 0.0]),
    ] {
        let path = after(&[a(direction, 3.0, 1.0, 3.0)]);

        assert_near(position(&path, 3.0), expected);
        for key in path.keys() {
            let start = level().at(Rational::ZERO);
            let moved = Camera {
                position: key.camera.position,
                ..start
            };
            assert_eq!(key.camera, moved, "{direction:?} changes only the position");
        }
    }
}

#[test]
fn a_zoom_changes_only_the_lens_and_evenly_by_its_ratio() {
    for (direction, halfway, whole) in [(ZoomIn, 70.0, 140.0), (ZoomOut, 17.5, 8.75)] {
        let path = after(&[a(direction, 4.0, 0.0, 2.0)]);

        assert!((lens(&path, 1.0) - halfway).abs() < 1e-5);
        assert!((lens(&path, 2.0) - whole).abs() < 1e-5);
        let first = path.at(Rational::ZERO);
        let last = path.at(time(2.0));
        assert_eq!(
            last,
            Camera {
                focal_length: last.focal_length,
                ..first
            }
        );
    }
}

#[test]
fn a_change_starts_with_its_span_grows_evenly_and_stays() {
    let path = after(&[a(DollyIn, 4.0, 1.0, 3.0), a(PanLeft, 60.0, 1.0, 3.0)]);

    for (at, gone, turned) in [
        (0.0, 0.0, 0.0),
        (0.9, 0.0, 0.0),
        (1.0, 0.0, 0.0),
        (1.5, 1.0, 15.0),
        (2.0, 2.0, 30.0),
        (3.0, 4.0, 60.0),
        (9.0, 4.0, 60.0),
    ] {
        let angle = f64::to_radians(turned);
        // The dolly goes where the camera looked when it started, though the
        // pan turns it meanwhile.
        assert_near(position(&path, at), [0.0, 0.0, -gone]);
        assert_near(looks(&path, at), [-angle.sin(), 0.0, -angle.cos()]);
    }
}

#[test]
fn a_move_goes_the_cameras_own_way_as_the_moves_before_it_left_it() {
    let path = after(&[a(PanLeft, 90.0, 0.0, 1.0), a(DollyIn, 2.0, 1.0, 2.0)]);
    let other = after(&[a(DollyIn, 2.0, 1.0, 2.0), a(PanLeft, 90.0, 0.0, 1.0)]);

    assert_near(position(&path, 2.0), [-2.0, 0.0, 0.0]);
    assert_near(position(&other, 2.0), [0.0, 0.0, -2.0]);
}

#[test]
fn a_move_in_the_middle_of_a_path_carries_what_follows_along() {
    let path = after(&[a(TruckRight, 6.0, 0.0, 3.0), a(TruckRight, 1.0, 5.0, 6.0)]);

    let more = path.with_moves(&[a(PedestalUp, 2.0, 1.0, 2.0)]).unwrap();

    // Where a key was, only the new Move is added.
    for (at, added) in [
        (0.0, 0.0),
        (1.0, 0.0),
        (2.0, 2.0),
        (3.0, 2.0),
        (5.0, 2.0),
        (6.0, 2.0),
        (60.0, 2.0),
    ] {
        let [x, y, z] = position(&path, at);
        assert_near(position(&more, at), [x, y + added, z]);
    }
    let times: Vec<_> = more.keys().iter().map(|key| key.time).collect();
    assert_eq!(times, [0.0, 1.0, 2.0, 3.0, 5.0, 6.0].map(time));
}

#[test]
fn overlapping_moves_add_up() {
    let path = after(&[a(DollyIn, 3.0, 0.0, 3.0), a(PanRight, 20.0, 2.0, 4.0)]);

    assert_near(position(&path, 2.5), [0.0, 0.0, -2.5]);
    let looks_right = |degrees: f64| {
        let angle = degrees.to_radians();
        [angle.sin(), 0.0, -angle.cos()]
    };
    assert_near(looks(&path, 2.5), looks_right(5.0));
    assert_near(looks(&path, 3.0), looks_right(10.0));
    assert_near(position(&path, 4.0), [0.0, 0.0, -3.0]);
    assert_near(looks(&path, 4.0), looks_right(20.0));
}

#[test]
fn a_full_circle_stays_one() {
    let path = after(&[a(PanLeft, 360.0, 0.0, 4.0)]);

    let times: Vec<_> = path.keys().iter().map(|key| key.time).collect();
    assert_eq!(times, [0.0, 1.0, 2.0, 3.0, 4.0].map(time));
    assert_near(looks(&path, 1.0), [-1.0, 0.0, 0.0]);
    assert_near(looks(&path, 2.0), [0.0, 0.0, 1.0]);
    assert_near(looks(&path, 3.0), [1.0, 0.0, 0.0]);
    assert_near(looks(&path, 4.0), [0.0, 0.0, -1.0]);

    // A second circle at the same time makes two of them.
    let twice = path.with_moves(&[a(PanLeft, 360.0, 0.0, 4.0)]).unwrap();
    assert_eq!(twice.keys().len(), 9);
    assert_near(looks(&twice, 1.0), [0.0, 0.0, 1.0]);
}

#[test]
fn every_move_reads_back_as_it_was_written() {
    let undirected = CameraPath::default();
    for (direction, amounts) in [
        (PanLeft, [0.5, 30.0, 400.0]),
        (PanRight, [0.5, 30.0, 400.0]),
        (TiltUp, [0.5, 30.0, 100.0]),
        (TiltDown, [0.5, 30.0, 100.0]),
        (RollClockwise, [0.5, 45.0, 720.0]),
        (RollCounterclockwise, [0.5, 45.0, 720.0]),
        (DollyIn, [0.01, 2.5, 300.0]),
        (DollyOut, [0.01, 2.5, 300.0]),
        (TruckLeft, [0.01, 2.5, 300.0]),
        (TruckRight, [0.01, 2.5, 300.0]),
        (PedestalUp, [0.01, 2.5, 300.0]),
        (PedestalDown, [0.01, 2.5, 300.0]),
        (ZoomIn, [1.01, 2.0, 10.0]),
        (ZoomOut, [1.01, 2.0, 10.0]),
    ] {
        for (amount, start) in amounts.into_iter().zip([0.0, 1.0, 0.25]) {
            let change = a(direction, amount, start, 3.0);

            let reading = undirected.with_moves(&[change]).unwrap().as_moves();

            assert_eq!(reading.moves, [change]);
            assert_eq!(reading.unexpressed, []);
        }
    }
}

#[test]
fn moves_that_overlap_or_follow_each_other_read_back_too() {
    for moves in [
        vec![a(DollyIn, 3.0, 0.0, 3.0), a(PanRight, 20.0, 2.0, 4.0)],
        vec![a(PanLeft, 270.0, 0.0, 6.0), a(DollyIn, 1.0, 1.0, 2.0)],
        vec![a(TruckLeft, 1.0, 0.0, 1.0), a(PedestalUp, 1.0, 1.0, 2.0)],
        vec![a(DollyIn, 1.0, 0.0, 1.0), a(DollyIn, 4.0, 1.0, 2.0)],
        vec![
            a(PanRight, 200.0, 0.0, 4.0),
            a(TiltUp, 10.0, 0.5, 1.0),
            a(ZoomIn, 2.0, 1.0, 5.0),
        ],
    ] {
        let reading = CameraPath::default().with_moves(&moves).unwrap().as_moves();

        assert_eq!(reading.moves, moves);
    }
}

#[test]
fn a_reading_says_what_no_move_can() {
    let still = CameraPath::default();
    assert_eq!(still.as_moves().moves, []);
    assert_eq!(still.as_moves().unexpressed, []);

    let first = still.keys()[0];
    let with = |change: fn(&mut Camera)| {
        let mut last = CameraKey {
            time: time(2.0),
            ..first
        };
        change(&mut last.camera);
        let path = CameraPath::new(vec![first, last]).unwrap();
        path.as_moves()
    };
    for (change, left_out) in [
        (
            (|camera| camera.focus_distance = Millionths::ONE) as fn(&mut Camera),
            Unexpressed::FocusDistance,
        ),
        (
            |camera| camera.f_stop = Some(Millionths::ONE),
            Unexpressed::FStop,
        ),
        (
            |camera| {
                camera.sensor = Sensor {
                    width: Millionths::ONE,
                    ..camera.sensor
                }
            },
            Unexpressed::Sensor,
        ),
    ] {
        let reading = with(change);
        assert_eq!(reading.moves, []);
        assert_eq!(reading.unexpressed, [left_out]);
    }

    // It cuts the corner at the middle key, which straight Moves don't.
    let corner = [(0.0, [0.0, 0.0]), (1.0, [4.0, 0.0]), (2.0, [4.0, 4.0])];
    let keys = corner.map(|(at, [x, z])| {
        let mut camera = level().at(Rational::ZERO);
        camera.position = [x, 0.0, z].map(number);
        CameraKey {
            time: time(at),
            camera,
        }
    });
    let reading = CameraPath::new(keys.to_vec()).unwrap().as_moves();
    let moves = [a(TruckRight, 4.0, 0.0, 1.0), a(DollyOut, 4.0, 1.0, 2.0)];
    assert_eq!(reading.moves, moves);
    assert_eq!(reading.unexpressed, []);
}

#[test]
fn a_move_that_makes_no_sense_is_refused() {
    let refused = |change| level().with_moves(&[change]).unwrap_err();
    let (start, end) = (time(1.0), time(1.0));

    assert_eq!(
        refused(a(DollyIn, 1.0, 1.0, 1.0)),
        CameraProblem::EmptySpan { start, end }
    );
    assert_eq!(
        refused(a(DollyIn, 1.0, -1.0, 1.0)),
        CameraProblem::BeforeStart { time: time(-1.0) }
    );
    for (direction, amount) in [
        (DollyIn, 0.0),
        (PanLeft, -5.0),
        (ZoomIn, 1.0),
        (ZoomOut, 0.5),
    ] {
        assert_eq!(
            refused(a(direction, amount, 0.0, 1.0)),
            CameraProblem::AmountTooSmall {
                direction,
                amount: number(amount)
            }
        );
    }
    let far = CameraProblem::OutOfRange { time: time(1.0) };
    assert_eq!(refused(a(ZoomIn, 1e6, 0.0, 1.0)), far);
    let dolly = a(DollyIn, 1e6, 0.0, 1.0);
    assert_eq!(level().with_moves(&[dolly, dolly]), Err(far));
    let most = 10_000;
    assert_eq!(
        refused(a(PanLeft, 1e6, 0.0, 1.0)),
        CameraProblem::TooManyKeys { most }
    );
}
