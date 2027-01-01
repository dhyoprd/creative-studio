//! The spike of ticket #325: whether splats can be sorted on the GPU wherever the
//! app runs (ADR-0025). What it found is on the ticket. It stays as the
//! start of the splat renderer, and goes when that is there.
//!
//! `cargo test --release -p studio-render --test splat_spike -- --ignored
//! --nocapture` measures on the hardware there is.

mod gpu;
mod measure;
mod sort;
mod splats;

use gpu::Gpu;
use sort::Sort;
use splats::{Eye, Gaussian, Painter};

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
    // One block, several, and more than one or two levels of sums, mostly with
    // a last block that isn't full.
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
    let middle = |eye: &Eye, wall: Option<f32>| {
        let corners: Vec<[f32; 6]> = wall.map_or(Vec::new(), |z| {
            let corner = |x: f32, y: f32| [x, y, z, 0.0, 1.0, 0.0];
            vec![corner(-9.0, -9.0), corner(9.0, -9.0), corner(0.0, 18.0)]
        });
        let scene = painter.scene(&gpu, &[red, blue], &[], 0, &corners);
        let picture = painter.paint(&gpu, &scene, eye, size);
        gpu.picture(&picture)[32 * 64 + 32]
    };
    let front = Eye::looking([0.0, 0.0, 6.0], [0.0; 3]);
    let back = Eye::looking([0.0, 0.0, -6.0], [0.0; 3]);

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
            let away = (f32::from(*found) / 255.0 - expected).abs();
            assert!(away < 0.02, "{name}: {found} for {expected}");
        }
    }
}
