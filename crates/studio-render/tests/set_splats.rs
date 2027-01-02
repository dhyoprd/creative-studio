//! Ticket #339: the splats of a Set are drawn among its meshes, each in its own
//! colours, by whatever adapter there is. What each Gaussian covers is worked out
//! here by another way than the shaders go.

mod common;

use std::slice;
use std::time::Instant;

use common::splats::*;
use common::studio::*;
use serde_json::json;
use studio_core::{
    Camera, Color, Correction, Environment, EnvironmentKind, Format, Light, LightKind,
    LightSettings, Millionths, Rational, ResolvedEnvironment, SetItemId, Transform,
};
use studio_render::{DrawState, Eye, FilmPasses, Orbit, SetFilm, Target};

const FRONT: (usize, f64) = (2, 1.0);
const BACK: (usize, f64) = (2, -1.0);
const BLACK: [f64; 3] = [0.0; 3];
/// From where the grid isn't seen.
const HIGH: [f64; 3] = [20.0, 300.0, -7.0];

/// One that nothing but what is placed is seen in.
fn dark() -> Studio {
    let mut studio = Studio::new();
    studio.set.environment = Some(ResolvedEnvironment {
        environment: Environment {
            kind: EnvironmentKind::Color(Color([Millionths::ZERO; 3])),
            brightness: Millionths::ONE,
        },
        media: None,
    });
    studio
}

fn pixel(shown: &Shown, [x, y]: [u32; 2]) -> Rgb {
    let at = ((y * SIZE.0 + x) * 4) as usize;
    shown.frame.data[at..at + 3].try_into().unwrap()
}

/// Checks each pixel of `shown` against what `ball` covers, which `put` puts where it
/// stands. Nothing else is there.
fn is_there(shown: &Shown, ball: &Ball, put: impl Fn([f64; 3]) -> [f64; 3]) {
    let mut lit = 0;
    for at in (0..SIZE.0 * SIZE.1).map(|at| [at % SIZE.0, at / SIZE.0]) {
        let covered = covers(&shown.view, ball, &put, at);
        let expected = over(ball.colour.map(f64::from), covered, BLACK);
        let found = pixel(shown, at);
        // Where it is cut off, a pixel may be on either side.
        let is_cut = covered < f64::from(ball.opacity) * 0.02;
        let most = if is_cut { 45 } else { 3 };
        assert!(
            is_near(found, expected, most),
            "{at:?}: {found:?} for {expected:?}"
        );
        lit += usize::from(covered > 0.1);
    }
    assert!(lit > 50, "it is hardly there");
}

fn about(axis: [f64; 3], angle: f64) -> [f64; 4] {
    let length = axis.iter().map(|x| x * x).sum::<f64>().sqrt();
    let [x, y, z] = axis.map(|x| x / length * (angle / 2.0).sin());
    [x, y, z, (angle / 2.0).cos()]
}

#[test]
fn a_gaussian_is_as_large_as_it_is_and_where_it_is() {
    for (at, scale, axis, angle) in [
        ([0.0; 3], [0.25; 3], [0.0, 0.0, 1.0], 0.0),
        ([0.3, 0.2, -0.4], [0.5, 0.05, 0.05], [0.0, 0.0, 1.0], 0.8),
        ([-0.3, 0.1, 0.2], [0.05, 0.05, 0.6], [0.0, 1.0, 0.0], 0.3),
        ([0.1, -0.2, 0.0], [0.1, 0.4, 0.02], [1.0, 2.0, -3.0], 2.0),
        ([0.0, 0.0, 0.3], [0.4, 0.02, 0.1], [1.0, 0.2, 0.1], 3.1),
    ] {
        let ball = Ball {
            at,
            scale,
            turn: about(axis, angle).map(|part| part as f32),
            colour: [0.9, 0.5, 0.25],
            opacity: 0.8,
            ..Ball::default()
        };
        let mut studio = dark();
        studio.place_splat(&ply(slice::from_ref(&ball)), HIGH);
        for side in [FRONT, (0, 1.0)] {
            let shown = studio.filmed(HIGH, side, 3.0);
            is_there(&shown, &ball, |own| [0, 1, 2].map(|i| own[i] + HIGH[i]));
        }
        assert_eq!(studio.state(), DrawState::Drawn);
    }
}

#[test]
fn a_splat_is_scaled_then_turned_then_moved_after_its_correction() {
    let ball = Ball {
        at: [0.2, 0.1, -0.1],
        scale: [0.3, 0.1, 0.05],
        turn: about([0.3, 1.0, 0.2], 0.7).map(|part| part as f32),
        colour: [0.2, 0.6, 0.9],
        opacity: 0.9,
        ..Ball::default()
    };
    let correct = (about([1.0, 0.0, 0.0], 3.1), 0.8);
    let turn = about([0.2, 0.9, -0.3], 1.1);
    for scale in [[1.5, 1.5, 1.5], [0.6, 1.8, 1.0], [-1.2, 1.0, 0.7]] {
        let mut studio = dark();
        let piece = studio.place_splat(&ply(slice::from_ref(&ball)), HIGH);
        piece.correction = Correction {
            rotation: millionths(correct.0),
            scale: Millionths::new(correct.1).unwrap(),
        };
        piece.piece.transform = Transform {
            position: millionths(HIGH),
            rotation: millionths(turn),
            scale: millionths(scale),
        };
        let shown = studio.filmed(HIGH, FRONT, 3.0);
        is_there(&shown, &ball, |own| {
            let upright = turned(correct.0, own).map(|x| x * correct.1);
            let placed = turned(turn, [0, 1, 2].map(|i| upright[i] * scale[i]));
            [0, 1, 2].map(|i| placed[i] + HIGH[i])
        });
    }
}

/// From either side what is nearer is mixed over what is behind it, as sRGB encodes
/// them, whether both are of one splat or of two.
#[test]
fn gaussians_that_overlap_are_mixed_from_back_to_front() {
    let ball = |z: f32, colour: [f32; 3], opacity: f32| Ball {
        at: [0.0, 0.0, z],
        scale: [0.5; 3],
        colour,
        opacity,
        ..Ball::default()
    };
    let both = [
        ball(0.5, [1.0, 0.0, 0.0], 0.5),
        ball(-0.5, [0.0, 0.0, 1.0], 0.75),
    ];
    let green = ball(0.0, [0.0, 1.0, 0.0], 0.5);
    let together: &[&[Ball]] = &[&both];
    let apart: &[&[Ball]] = &[&both[..1], &both[1..]];
    // One goes between two of another.
    let between: &[&[Ball]] = &[&both, &[green]];
    for (splats, side, expected) in [
        (together, FRONT, [0.5, 0.0, 0.375]),
        (together, BACK, [0.125, 0.0, 0.75]),
        (apart, FRONT, [0.5, 0.0, 0.375]),
        (apart, BACK, [0.125, 0.0, 0.75]),
        (between, FRONT, [0.5, 0.25, 0.1875]),
        (between, BACK, [0.0625, 0.125, 0.75]),
    ] {
        let mut studio = dark();
        for splat in splats {
            studio.place_splat(&ply(splat), HIGH);
        }
        for _ in 0..2 {
            let found = studio.filmed(HIGH, side, 6.0).at(HIGH);
            let covers: f64 = expected.iter().sum();
            let expected = over(expected.map(|part| part / covers), covers, BLACK);
            assert!(is_near(found, expected, 3), "{found:?} for {expected:?}");
            studio.set.set_pieces.reverse();
        }
    }
}

#[test]
fn splats_and_meshes_hide_each_other() {
    let [x, y, z] = HIGH;
    let yellow = Ball {
        scale: [0.1; 3],
        colour: [1.0, 1.0, 0.0],
        ..Ball::default()
    };
    let yellow = ply(&[yellow]);
    let red = plain([1.0, 0.0, 0.0, 1.0], json!({}));
    // Before it, inside and behind.
    for (splat_z, side, seen) in [
        (1.2, FRONT, YELLOW),
        (0.0, FRONT, RED),
        (-1.2, FRONT, RED),
        (1.2, BACK, RED),
        (-1.2, BACK, YELLOW),
    ] {
        let mut studio = dark();
        studio.place_splat(&yellow, [x, y, z + splat_z]);
        studio.place(&red, HIGH);
        let shown = studio.filmed(HIGH, side, 4.0);
        let found = shown.at([x, y, z + splat_z]);
        assert!(is_near(found, seen, 4), "{splat_z}, {side:?}: {found:?}");
        // It is beside it, where the splat covers nothing.
        assert_eq!(shown.at([x + 0.45, y + 0.45, z + 0.5 * side.1]), RED);
    }
    // One that reaches through a side is cut off by it, and half of a pixel where the
    // mesh ends is of each.
    let mut studio = dark();
    let wide = Ball {
        scale: [2.0, 2.0, 0.01],
        colour: [1.0, 1.0, 0.0],
        ..Ball::default()
    };
    studio.place_splat(&ply(&[wide]), [x, y, z - 2.0]);
    studio.place(&red, HIGH);
    let shown = studio.filmed(HIGH, FRONT, 4.0);
    let edge = [x + 0.5, y, z + 0.5];
    assert_eq!(shown.beside(edge, [-2.0, 0.0]), RED);
    let beside = shown.beside(edge, [2.0, 0.0]);
    assert!(beside[0] > 200 && beside[1] > 200, "{beside:?}");
    for off in [-1.0, 0.0, 1.0] {
        let found = shown.beside(edge, [off, 0.0]);
        assert!(found[0] > 200, "nothing dark is between them: {found:?}");
    }
}

/// What is seen through is mixed with the splats behind it, and covered by those
/// before it.
#[test]
fn splats_are_seen_through_glass_and_before_it() {
    let [x, y, z] = HIGH;
    let yellow = ply(&[Ball {
        scale: [0.4; 3],
        colour: [1.0, 1.0, 0.0],
        ..Ball::default()
    }]);
    let glass = plain([0.0, 0.0, 1.0, 0.5], json!({ "alphaMode": "BLEND" }));
    // Half of each in linear light, which sRGB writes as 188.
    for (splat_z, side, seen) in [
        (-1.5, FRONT, [188, 188, 188]),
        (0.0, FRONT, [188, 188, 188]),
        (1.5, FRONT, YELLOW),
        (1.5, BACK, [188, 188, 188]),
    ] {
        let mut studio = dark();
        studio.place(&glass, HIGH);
        studio.place_splat(&yellow, [x, y, z + splat_z]);
        let found = studio.filmed(HIGH, side, 5.0).at(HIGH);
        assert!(is_near(found, seen, 4), "{splat_z}, {side:?}: {found:?}");
    }
}

/// The real spherical harmonic of `degree` and `order` along `d`, by its
/// definition over Legendre's functions, with the sign of Condon and Shortley as
/// captures have it.
fn harmonic(degree: i32, order: i32, d: [f64; 3]) -> f64 {
    let (z, round) = (d[2], d[1].atan2(d[0]));
    let m = order.abs();
    let mut of_m = 1.0;
    for odd in (1..=m).map(|n| f64::from(2 * n - 1)) {
        of_m *= -odd * (1.0 - z * z).sqrt();
    }
    let (mut before, mut legendre) = (0.0, of_m);
    for l in m + 1..=degree {
        let next = f64::from(2 * l - 1) * z * legendre - f64::from(l + m - 1) * before;
        (before, legendre) = (legendre, next / f64::from(l - m));
    }
    let falling: f64 = (degree - m + 1..=degree + m).map(f64::from).product();
    let size = (f64::from(2 * degree + 1) / (4.0 * std::f64::consts::PI) / falling).sqrt();
    let turn = match order {
        0 => 1.0,
        1.. => std::f64::consts::SQRT_2 * (f64::from(m) * round).cos(),
        _ => std::f64::consts::SQRT_2 * (f64::from(m) * round).sin(),
    };
    size * legendre * turn
}

/// Every harmonic of each degree, seen from several sides: along the splat's own
/// axes, however it is corrected and turned.
#[test]
fn colours_change_with_where_they_are_seen_from() {
    let correct = about([1.0, 0.5, 0.0], 2.0);
    let turn = about([0.2, 0.9, -0.3], 1.1);
    let back = |[x, y, z, w]: [f64; 4]| [-x, -y, -z, w];
    for degree in 1..=3 {
        let orders = (1..=degree).flat_map(|n| (-n..=n).map(move |order| (n, order)));
        for (nth, (of, order)) in orders.clone().enumerate() {
            let amounts = [0.4, -0.3, 0.2];
            let mut harmonics = vec![[0.0; 3]; orders.clone().count()];
            harmonics[nth] = amounts.map(|amount| amount as f32);
            let ball = Ball {
                scale: [0.5; 3],
                colour: [0.5; 3],
                harmonics,
                ..Ball::default()
            };
            let mut studio = dark();
            let piece = studio.place_splat(&ply(&[ball]), HIGH);
            piece.correction.rotation = millionths(correct);
            piece.piece.transform.rotation = millionths(turn);
            for (axis, end) in SIDES {
                let found = studio.filmed(HIGH, (axis, end), 4.0).at(HIGH);
                let mut along = [0.0; 3];
                along[axis] = -end;
                let own = turned(back(correct), turned(back(turn), along));
                let colour = amounts.map(|amount| 0.5 + amount * harmonic(of, order, own));
                let expected = colour.map(|part| (part * 255.0).round() as u8);
                assert!(
                    is_near(found, expected, 2),
                    "{degree}: {of}, {order} from {axis}, {end}: {found:?} for {expected:?}"
                );
            }
        }
    }
}

#[test]
fn lights_do_not_change_a_splat() {
    let mut studio = dark();
    let ball = Ball {
        scale: [0.5; 3],
        colour: [0.5, 0.25, 0.75],
        ..Ball::default()
    };
    studio.place_splat(&ply(&[ball]), HIGH);
    let without = studio.filmed(HIGH, FRONT, 4.0);
    studio.set.lights.push(Light {
        id: SetItemId(9),
        name: String::new(),
        settings: LightSettings {
            kind: LightKind::Directional {
                direction: millionths([0.0, 0.0, -1.0]),
            },
            color: Color(millionths([1.0, 0.0, 0.0])),
            brightness: Millionths::whole(8),
        },
    });
    let with = studio.filmed(HIGH, FRONT, 4.0);
    assert!(without.frame.data == with.frame.data);
    assert!(
        is_near(with.at(HIGH), [128, 64, 191], 2),
        "{:?}",
        with.at(HIGH)
    );
}

/// A `.glb` may say that its colours are amounts of light.
#[test]
fn colours_that_are_amounts_of_light_are_shown_as_such() {
    for (space, seen) in [
        ("srgb_rec709_display", [128, 64, 191]),
        ("lin_rec709_display", [188, 137, 225]),
    ] {
        let mut studio = dark();
        studio.place_splat(&glb(space, [0.5, 0.25, 0.75]), HIGH);
        let found = studio.filmed(HIGH, FRONT, 4.0).at(HIGH);
        assert!(is_near(found, seen, 2), "{space}: {found:?}");
    }
}

/// Beside the camera there is no end to how large something gets, and it is out of
/// the picture.
#[test]
fn what_is_beside_the_camera_is_not_smeared_over_the_picture() {
    let beside = |at| Ball {
        at,
        scale: [0.05; 3],
        ..Ball::default()
    };
    let all = [[1.0, 0.0, -0.1], [-1.0, 0.3, -0.06], [0.2, -2.0, -0.2]].map(beside);
    let mut studio = dark();
    studio.place_splat(&ply(&all), HIGH);
    let shown = studio.filmed(HIGH, FRONT, 0.0);
    let pixels = shown.frame.data.chunks_exact(4);
    assert!(pixels.map(|pixel| &pixel[..3]).all(|pixel| pixel == [0; 3]));
}

/// The grid is under what stands on it, and over what is below it.
#[test]
fn lines_are_drawn_among_splats() {
    let blue = |y: f32| Ball {
        at: [0.0, y, 0.0],
        scale: [9.0, 0.01, 9.0],
        colour: [0.0, 0.0, 1.0],
        ..Ball::default()
    };
    // Where nothing else is.
    let there = [15.0, 0.0, 15.0];
    let above = Orbit {
        target: there,
        distance: 6.0,
        around: 0.0,
        above: 1.2,
    };
    let lines = |y: f32| {
        let mut studio = dark();
        studio.place_splat(&ply(&[blue(y)]), there);
        let shown = studio.shown(Eye::Outside(above));
        let middle = (SIZE.0 / 4..SIZE.0 * 3 / 4).flat_map(|x| (90..150).map(move |y| [x, y]));
        let is_line = |at: &[u32; 2]| pixel(&shown, *at)[1] > 30;
        middle.filter(is_line).count()
    };
    let (over, under) = (lines(-0.2), lines(0.2));
    assert!(over > 100 && under < over / 4, "{over} over, {under} under");
}

#[test]
fn a_splat_has_a_box_until_it_is_there_and_if_it_cannot_be() {
    let [x, y, z] = HIGH;
    let corner = [x + 0.5, y + 0.5, z + 0.5];
    let mut studio = dark();
    studio.place_splat(&ply(&[Ball::default()]), HIGH);
    studio.filmed(HIGH, FRONT, 3.0);
    let files = std::mem::take(&mut studio.files);
    let view = studio.view(Eye::Lens);
    studio.draw(&view);
    assert_eq!(studio.state(), DrawState::Waiting);
    assert_ne!(studio.as_drawn(&view).at(corner), [0; 3]);
    studio.files = files;
    let shown = studio.filmed(HIGH, FRONT, 3.0);
    assert_eq!(shown.at(corner), [0; 3]);

    // What it was imported as is what it is.
    studio.set.set_pieces.clear();
    studio.place_splat(&painted(), HIGH);
    studio.filmed(HIGH, FRONT, 3.0);
    let why = "it isn't what it was imported as".to_owned();
    assert_eq!(studio.state(), DrawState::Refused(why));
}

/// The pointer finds a splat by its box.
#[test]
fn a_splat_is_under_the_pointer_and_stood_on() {
    let [x, y, z] = HIGH;
    let mut studio = dark();
    studio.place_splat(&ply(&[Ball::default()]), HIGH);
    studio.place(&painted(), [x, y, z - 3.0]);
    let shown = studio.filmed(HIGH, FRONT, 4.0);
    let under = |at| {
        studio
            .renderer
            .under(shown.view.seen(at).unwrap(), [0.01; 2])
    };
    assert_eq!(under(HIGH), Some(Target::Item(SetItemId(1))));
    assert_eq!(
        under([x + 0.45, y + 0.45, z + 0.5]),
        Some(Target::Item(SetItemId(1)))
    );
    let size = [[-0.5; 3], [0.5; 3]];
    studio.filmed(HIGH, (1, 1.0), 4.0);
    let on_it = studio.renderer.position_on([0.0; 2], size).unwrap();
    assert!((on_it[1] - (y + 1.0)).abs() < 1e-4, "{on_it:?}");
}

/// Made up, and as near to a capture of a room as that goes: flakes of 4 to 16 mm on
/// a ball and on the floor beneath it, and one in a hundred from 5 to 40 cm in the
/// distance all around. With harmonics of the third degree.
fn capture(length: usize) -> Vec<Ball> {
    let mut state = 325_u64;
    let mut share = || {
        // SplitMix64, of Steele, Lea and Flood.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        f64::from((mixed ^ (mixed >> 31)) as u32) / f64::from(u32::MAX)
    };
    let balls = (0..length).map(|nth| {
        let size = 0.004 + 0.012 * share() * share();
        let turn = share() * std::f64::consts::TAU;
        let (at, normal, size) = if nth % 100 == 0 {
            let far = 4.0 + 8.0 * share();
            let at = [far * turn.cos(), 5.0 * share(), far * turn.sin()];
            (at, [0.0, 0.0, 1.0], 0.05 + 0.35 * share())
        } else if nth % 3 > 0 {
            let y = share() * 2.0 - 1.0;
            let round = (1.0 - y * y).sqrt();
            let normal = [round * turn.cos(), y, round * turn.sin()];
            ([normal[0], normal[1] + 1.0, normal[2]], normal, size)
        } else {
            let at = [share() * 8.0 - 4.0, 0.0, share() * 8.0 - 4.0];
            (at, [0.0, 1.0, 0.0], size)
        };
        // From z to the normal.
        let facing = about([-normal[1], normal[0], 1e-9], normal[2].acos());
        Ball {
            at: at.map(|x| x as f32),
            scale: [1.5, 1.0, 0.15].map(|side| (side * size) as f32),
            turn: facing.map(|part| part as f32),
            colour: [0.85, 0.35 + 0.4 * (nth % 2) as f32, 0.2],
            opacity: 0.35 + 0.6 * share() as f32,
            harmonics: (0..15)
                .map(|_| [0; 3].map(|_| (share() as f32 - 0.5) * 0.04))
                .collect(),
        }
    });
    balls.collect()
}

/// `cargo test --release -p studio-render --test set_splats -- --ignored --nocapture`.
/// The last picture goes to the file that `SPLAT_PICTURE` names, if it names one.
#[test]
#[ignore = "says how fast the hardware is"]
fn a_million_gaussians_are_measured() {
    const SIZE: (u32, u32) = (1920, 1080);
    let shared = studio_render::shared_device().unwrap();
    println!("{:?}", shared.adapter.get_info());
    let mut studio = Studio::new();
    studio.place_splat(&ply(&capture(1_000_000)), [0.0; 3]);
    studio.place(&painted(), [0.0, 1.5, 0.0]);
    let mut orbit = Orbit {
        target: [0.0, 0.8, 0.0],
        distance: 4.5,
        around: 0.6,
        above: 0.25,
    };
    let files = studio.files.clone();
    let draw = |orbit: Orbit, studio: &mut Studio| {
        let view = studio.view(Eye::Outside(orbit));
        let began = Instant::now();
        let file = |blob: &_| files.get(blob).cloned().map(Ok);
        studio.renderer.draw(&view, SIZE, file).unwrap();
        let done = wgpu::PollType::wait_indefinitely();
        shared.device.poll(done).unwrap();
        began.elapsed().as_secs_f64() * 1e3
    };
    let (began, mut longest) = (Instant::now(), 0.0_f64);
    loop {
        orbit = orbit.turned(0.01, 0.0);
        longest = longest.max(draw(orbit, &mut studio));
        let mut states = studio.renderer.drawn().map(|(_, state)| state);
        if states.all(|state| *state == DrawState::Drawn) {
            break;
        }
    }
    println!(
        "there after {:?}; meanwhile no picture took longer than {longest:.1} ms",
        began.elapsed()
    );
    for (name, distance) in [("whole", 4.5), ("close", 1.9)] {
        orbit.distance = distance;
        let mut times: Vec<f64> = (0..60)
            .map(|_| {
                orbit = orbit.turned(0.01, 0.0);
                draw(orbit, &mut studio)
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: {:.1} ms, and {:.1} ms at most",
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
    studio.film_with(Camera {
        position: millionths([0.0, 0.8, 4.5]),
        ..Camera::default()
    });
    let size = Format::new(SIZE.0, SIZE.1).unwrap();
    let file = |blob: &_| files[blob].clone();
    let film = SetFilm::open(&studio.set, size, FilmPasses::ALL, None, file, || true).unwrap();
    for (name, map) in [("depth", true), ("normals", false)] {
        let began = Instant::now();
        match map {
            true => drop(film.nearness(Rational::ZERO).unwrap()),
            false => drop(film.normals(Rational::ZERO).unwrap()),
        }
        let took = began.elapsed().as_secs_f64() * 1e3;
        println!("{name} of a whole splat, read back: {took:.1} ms");
    }
    if let Ok(file) = std::env::var("SPLAT_PICTURE") {
        let frame = studio.renderer.read_back().unwrap();
        let (width, height) = (frame.width, frame.height);
        let picture = image::RgbaImage::from_raw(width, height, frame.data).unwrap();
        picture.save(file).unwrap();
    }
}
