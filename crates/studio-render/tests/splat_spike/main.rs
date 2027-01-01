//! The spike of ticket #325: whether splats can be sorted on the GPU wherever the
//! app runs (ADR-0025). What it found is on the ticket. It stays as the
//! start of the splat renderer, and goes when that is there.
//!
//! `cargo test --release -p studio-render --test splat_spike -- --ignored
//! --nocapture --test-threads 1` measures on the hardware there is, and writes
//! its pictures to the folder that `SPLAT_PICTURES` names, if it names one.

mod gpu;
mod measure;
mod sort;
mod splats;

use gpu::Gpu;
use sort::Sort;
use splats::{Gaussian, Painter, View, cross, dot, halves, unit, words};

/// Numbers that look random and are the same everywhere.
pub struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        // SplitMix64, of Steele, Lea and Flood.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (mixed ^ (mixed >> 31)) as u32
    }

    /// From 0 to 1.
    fn share(&mut self) -> f32 {
        self.next() as f32 / u32::MAX as f32
    }
}

/// `keys` with where they are, as the GPU sorts them.
fn sorted(gpu: &Gpu, sort: &Sort, keys: &[u32]) -> Vec<(u32, u32)> {
    let length = keys.len() as u32;
    let pairs = gpu.holding(keys.iter().zip(0..).flat_map(|(key, at)| [*key, at]));
    let sorting = sort.of(gpu, &pairs, length, 32);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    sorting.run(&mut encoder.begin_compute_pass(&Default::default()));
    gpu.queue.submit([encoder.finish()]);
    let read = gpu.read(&pairs);
    let pairs = read.as_chunks::<2>().0.iter();
    pairs
        .take(keys.len())
        .map(|[key, at]| (*key, *at))
        .collect()
}

/// By a stable sort on the CPU, where those with the same key stay in order.
fn expected(keys: &[u32]) -> Vec<(u32, u32)> {
    let mut pairs: Vec<(u32, u32)> = keys.iter().copied().zip(0..).collect();
    pairs.sort_by_key(|(key, _)| *key);
    pairs
}

#[test]
fn the_gpu_sorts_as_the_cpu_does() {
    let gpu = Gpu::shared();
    println!("{:?}", gpu.adapter);
    let sort = Sort::new(&gpu);
    // One block, several, and one or two levels of sums, mostly with a last
    // block that isn't full.
    for length in [
        1, 2, 255, 1023, 1024, 1025, 16_384, 16_385, 100_003, 300_000,
    ] {
        let mut random = Random(length);
        let mut keys = |make: &dyn Fn(u32) -> u32| -> Vec<u32> {
            (0..length).map(|_| make(random.next())).collect()
        };
        let all = [
            ("any", keys(&|number| number)),
            (
                "a few",
                keys(&|number| [0, 7, 1 << 31, u32::MAX][number as usize % 4]),
            ),
            ("one", keys(&|_| 0x1234_5678)),
            ("falling", (0..length as u32).rev().collect()),
        ];
        for (kind, keys) in all {
            let (found, expected) = (sorted(&gpu, &sort, &keys), expected(&keys));
            // Not as a whole, which would print them all.
            let wrong = found.iter().zip(&expected).position(|(a, b)| a != b);
            assert_eq!(wrong, None, "{kind} of {length}");
            assert_eq!(found.len(), expected.len());
        }
    }
}

/// Two that overlap are mixed by how far away they are, from either side, and a
/// mesh between them hides the one behind it.
#[test]
fn gaussians_are_blended_from_back_to_front_against_a_mesh() {
    let gpu = Gpu::shared();
    let painter = Painter::new(&gpu, 1);
    let ball = |z: f32, colour: [f32; 3], opacity: f32| Gaussian {
        at: [0.0, 0.0, z],
        scale: [0.4; 3],
        turn: [0.0, 0.0, 0.0, 1.0],
        colour,
        opacity,
    };
    let red = ball(0.5, [1.0, 0.0, 0.0], 0.5);
    let blue = ball(-0.5, [0.0, 0.0, 1.0], 0.75);
    let size = (64, 64);
    let middle = |eye: &View, wall: Option<f32>| {
        let corners: Vec<[f32; 6]> = wall.map_or(Vec::new(), |z| {
            let corner = |x: f32, y: f32| [x, y, z, 0.0, 1.0, 0.0];
            vec![corner(-9.0, -9.0), corner(9.0, -9.0), corner(0.0, 18.0)]
        });
        let drawn = painter.drawn(&gpu, &[red, blue], &[], 0, &corners);
        let picture = painter.paint(&gpu, &drawn, eye, size);
        gpu.picture(&picture)[32 * 64 + 32]
    };
    let front = View::looking([0.0, 0.0, 6.0], [0.0; 3]);
    let back = View::looking([0.0, 0.0, -6.0], [0.0; 3]);

    // What is behind is seen through what is before it.
    for (name, found, expected) in [
        ("red first", middle(&front, None), [0.5, 0.0, 0.375]),
        ("blue first", middle(&back, None), [0.125, 0.0, 0.75]),
        ("a wall between", middle(&front, Some(0.0)), [0.5, 0.5, 0.0]),
        (
            "from behind it",
            middle(&back, Some(0.0)),
            [0.0, 0.25, 0.75],
        ),
        ("a wall before", middle(&front, Some(2.0)), [0.0, 1.0, 0.0]),
    ] {
        for (found, expected) in found.iter().zip(expected) {
            let away = (found - expected).abs();
            assert!(away < 0.02, "{name}: {found} for {expected}");
        }
    }
}

/// Where `at` is in a picture of `side` pixels, from its middle and upwards.
fn projected(view: &View, at: [f32; 3], side: f32) -> [f32; 2] {
    let from = [0, 1, 2].map(|i| at[i] - view.at[i]);
    let axis = |row: usize| [0, 1, 2].map(|column| view.to_eye[column][row]);
    let away = -dot(axis(2), from);
    [axis(0), axis(1)].map(|axis| dot(axis, from) / away * view.focal * side)
}

/// How much of `gaussian` covers the pixel `from` the picture's middle, worked
/// out from where its middle and its three ends come to be.
fn covers(view: &View, gaussian: &Gaussian, from: [f32; 2], side: f32) -> f32 {
    let [x, y, z, w] = gaussian.turn;
    let turned = |v: [f32; 3]| {
        let across = cross([x, y, z], v).map(|n| n * 2.0);
        let again = cross([x, y, z], across);
        [0, 1, 2].map(|i| v[i] + w * across[i] + again[i])
    };
    let middle = projected(view, gaussian.at, side);
    let (mut xx, mut xy, mut yy) = (0.3, 0.0, 0.3);
    for axis in 0..3 {
        let mut end = [0.0; 3];
        end[axis] = 0.01;
        let end = turned(end);
        let end = projected(view, [0, 1, 2].map(|i| gaussian.at[i] + end[i]), side);
        let long = gaussian.scale[axis] / 0.01;
        let [dx, dy] = [0, 1].map(|i| (end[i] - middle[i]) * long);
        (xx, xy, yy) = (xx + dx * dx, xy + dx * dy, yy + dy * dy);
    }
    let [dx, dy] = [0, 1].map(|i| from[i] - middle[i]);
    let away = (yy * dx * dx - 2.0 * xy * dx * dy + xx * dy * dy) / (xx * yy - xy * xy);
    match away <= 9.0 {
        true => gaussian.opacity * (-0.5 * away).exp(),
        false => 0.0,
    }
}

/// One that is long, turned and not in the middle covers what its ends say.
#[test]
fn a_long_gaussian_lies_as_it_is_turned() {
    let gpu = Gpu::shared();
    let painter = Painter::new(&gpu, 1);
    let view = View::looking([1.0, 2.0, 5.0], [0.0; 3]);
    let about = |axis: [f32; 3], angle: f32| {
        let [x, y, z] = unit(axis).map(|n| n * (angle / 2.0).sin());
        [x, y, z, (angle / 2.0).cos()]
    };
    for (at, scale, turn) in [
        ([0.0; 3], [0.5, 0.05, 0.05], about([0.0, 0.0, 1.0], 0.8)),
        (
            [0.9, 0.5, -1.0],
            [0.05, 0.05, 0.6],
            about([0.0, 1.0, 0.0], 0.3),
        ),
        (
            [-0.8, -0.3, 1.0],
            [0.1, 0.4, 0.02],
            about([1.0, 2.0, -3.0], 2.0),
        ),
    ] {
        let gaussian = Gaussian {
            at,
            scale,
            turn,
            colour: [1.0; 3],
            opacity: 0.9,
        };
        let drawn = painter.drawn(&gpu, &[gaussian], &[], 0, &[]);
        let picture = gpu.picture(&painter.paint(&gpu, &drawn, &view, (128, 128)));
        let mut lit = 0;
        for (index, found) in picture.iter().enumerate() {
            let (column, row) = (index % 128, index / 128);
            let from = [column as f32 - 63.5, 63.5 - row as f32];
            let expected = covers(&view, &gaussian, from, 128.0);
            // Where it is cut off, a pixel may be on either side.
            let away = (found[0] - expected).abs();
            assert!(
                away < 0.015,
                "{at:?} at {from:?}: {} for {expected}",
                found[0]
            );
            lit += usize::from(expected > 0.1);
        }
        assert!(lit > 50, "{at:?} is hardly there");
    }
}

/// It is out of the picture, however little is between it and the camera.
#[test]
fn what_is_beside_the_camera_is_not_smeared_over_the_picture() {
    let gpu = Gpu::shared();
    let painter = Painter::new(&gpu, 1);
    let view = View::looking([0.0; 3], [0.0, 0.0, -1.0]);
    let beside = |at| Gaussian {
        at,
        scale: [0.05; 3],
        turn: [0.0, 0.0, 0.0, 1.0],
        colour: [1.0; 3],
        opacity: 1.0,
    };
    let all = [[1.0, 0.0, -0.1], [-1.0, 0.3, -0.06], [0.2, -2.0, -0.2]].map(beside);
    let drawn = painter.drawn(&gpu, &all, &[], 0, &[]);

    let picture = gpu.picture(&painter.paint(&gpu, &drawn, &view, (64, 64)));

    assert!(picture.iter().all(|pixel| pixel[0] == 0.0));
}

/// The real spherical harmonic of `degree` and `order` along `d`, by its
/// definition over Legendre's functions, with the sign of Condon and Shortley as
/// captures have it.
fn harmonic(degree: i32, order: i32, d: [f32; 3]) -> f32 {
    let (z, round) = (f64::from(d[2]), f64::from(d[1]).atan2(d[0].into()));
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
    (size * legendre * turn) as f32
}

/// Every one of the fifteen, in each of the colours.
#[test]
fn harmonics_colour_by_where_it_is_seen_from() {
    let gpu = Gpu::shared();
    let painter = Painter::new(&gpu, 1);
    let ball = Gaussian {
        at: [0.0; 3],
        scale: [0.4; 3],
        turn: [0.0, 0.0, 0.0, 1.0],
        colour: [0.5; 3],
        opacity: 1.0,
    };
    let orders = (1..=3).flat_map(|degree| (-degree..=degree).map(move |order| (degree, order)));
    for (nth, (degree, order)) in orders.enumerate() {
        let amounts = [0.25, -0.125, 0.0625];
        let mut numbers = vec![0.0; words(3) * 2];
        numbers[nth * 3..][..3].copy_from_slice(&amounts);
        let harmonics: Vec<u32> = numbers
            .as_chunks::<2>()
            .0
            .iter()
            .map(|two| halves(*two))
            .collect();
        let drawn = painter.drawn(&gpu, &[ball], &harmonics, 3, &[]);
        for from in [[1.0, 2.0, 5.0], [-4.0, 1.5, 2.0], [2.0, -3.0, -3.5]] {
            let view = View::looking(from, [0.0; 3]);
            let picture = gpu.picture(&painter.paint(&gpu, &drawn, &view, (64, 64)));
            let found = picture[32 * 64 + 32];

            let covers = covers(&view, &ball, [0.5, -0.5], 64.0);
            // As it is seen, and not as it looks back.
            let along = unit(from.map(|n: f32| -n));
            for (found, amount) in found.iter().zip(amounts) {
                let expected = (0.5 + amount * harmonic(degree, order, along)) * covers;
                let away = (found - expected).abs();
                assert!(
                    away < 0.003,
                    "{degree}, {order} from {from:?}: {found} for {expected}"
                );
            }
        }
    }
}
