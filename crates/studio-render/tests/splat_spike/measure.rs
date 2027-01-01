//! How long a million Gaussians take, for the ticket.

use std::f32::consts::TAU;
use std::time::Instant;

use crate::Random;
use crate::gpu::Gpu;
use crate::splats::{Eye, Gaussian, Painter, cross, halves, unit};

const MILLION: usize = 1_000_000;
const SIZE: (u32, u32) = (1920, 1080);

/// Flakes as a capture has them, on a ball and on the floor beneath it, with
/// harmonics of the third degree.
fn capture(length: usize) -> (Vec<Gaussian>, Vec<u32>) {
    let mut random = Random(325);
    let splats = (0..length).map(|nth| {
        let (at, normal, colour) = if nth % 3 > 0 {
            let y = random.share() * 2.0 - 1.0;
            let turn = random.share() * TAU;
            let round = (1.0 - y * y).sqrt();
            let normal = [round * turn.cos(), y, round * turn.sin()];
            let at = [normal[0], normal[1] + 1.0, normal[2]];
            let stripe = ((turn / TAU * 12.0).floor() + (y * 6.0).floor()).rem_euclid(2.0);
            (at, normal, [0.85, 0.35 + 0.4 * stripe, 0.15 + 0.1 * stripe])
        } else {
            let at = [random.share() * 8.0 - 4.0, 0.0, random.share() * 8.0 - 4.0];
            let check = (at[0].floor() + at[2].floor()).rem_euclid(2.0);
            (
                at,
                [0.0, 1.0, 0.0],
                [0.25 + 0.2 * check, 0.3 + 0.2 * check, 0.4],
            )
        };
        let size = 0.004 + 0.012 * random.share() * random.share();
        Gaussian {
            at,
            scale: [size * 1.5, size, size * 0.15],
            turn: from_z_to(normal),
            colour,
            opacity: 0.35 + 0.6 * random.share(),
        }
    });
    let splats = splats.collect();
    // 45 numbers each, in 23 words.
    let harmonics = (0..length * 23).map(|_| {
        let small = |random: &mut Random| (random.share() - 0.5) * 0.04;
        halves([small(&mut random), small(&mut random)])
    });
    let harmonics = harmonics.collect();
    (splats, harmonics)
}

/// The shortest turn that brings z to `normal`.
fn from_z_to(normal: [f32; 3]) -> [f32; 4] {
    let z = [0.0, 0.0, 1.0];
    if normal[2] < -0.999 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    let [x, y, _] = cross(z, normal);
    let w = 1.0 + normal[2];
    let length = (x * x + y * y + w * w).sqrt();
    [x / length, y / length, 0.0, w / length]
}

/// A slab that stands in the ball.
fn slab() -> Vec<[f32; 6]> {
    let (low, high) = ([-1.6_f32, 0.4, -0.25], [1.6, 1.1, 0.25]);
    let mut corners = Vec::new();
    for axis in 0..3 {
        for side in [low, high] {
            let (b, c) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut normal = [0.0; 3];
            normal[axis] = side[axis].signum();
            let light = unit([0.4, 0.8, 0.6]);
            let shade = 0.35 + 0.5 * crate::splats::dot(normal, light).max(0.0);
            let corner = |across: bool, along: bool| {
                let mut at = side;
                at[b] = if across { high[b] } else { low[b] };
                at[c] = if along { high[c] } else { low[c] };
                [at[0], at[1], at[2], 0.3 * shade, 0.6 * shade, shade]
            };
            let [p, q, r, s] = [(false, false), (true, false), (false, true), (true, true)]
                .map(|(across, along)| corner(across, along));
            corners.extend([p, q, r, r, q, s]);
        }
    }
    corners
}

/// In milliseconds: projecting, sorting and blending, each in the middle of
/// several.
fn parts(
    gpu: &Gpu,
    painter: &Painter,
    scene: &crate::splats::Scene,
    eye: &Eye,
    bits: u32,
) -> [f64; 3] {
    let targets = painter.targets(gpu, SIZE);
    let times = gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: 6,
    });
    let buffer = |usage| {
        gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 48,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let mut all = Vec::new();
    // A CPU that stands in for a GPU takes its time.
    let times_over = match gpu.adapter.device_type {
        wgpu::DeviceType::Cpu => 3,
        _ => 15,
    };
    for _ in 0..times_over {
        let resolved = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 48,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = buffer(wgpu::BufferUsages::MAP_READ);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        painter.encode(gpu, scene, eye, &targets, bits, Some(&times), &mut encoder);
        encoder.resolve_query_set(&times, 0..6, &resolved, 0);
        encoder.copy_buffer_to_buffer(&resolved, 0, &readback, 0, 48);
        gpu.queue.submit([encoder.finish()]);
        let words = gpu.mapped(&readback);
        let ticks: Vec<u64> = (words.as_chunks::<2>().0.iter())
            .map(|[low, high]| u64::from(*low) | u64::from(*high) << 32)
            .collect();
        let period = f64::from(gpu.queue.get_timestamp_period()) / 1e6;
        all.push([0, 2, 4].map(|at| ticks[at + 1].saturating_sub(ticks[at]) as f64 * period));
    }
    [0, 1, 2].map(|part| {
        let mut part: Vec<f64> = all.iter().map(|times| times[part]).collect();
        part.sort_by(f64::total_cmp);
        part[part.len() / 2]
    })
}

#[test]
#[ignore = "takes hardware, and says how fast that is"]
fn a_million_gaussians_are_measured() {
    let eyes = [
        ("whole", Eye::looking([2.4, 1.9, 3.6], [0.0, 0.8, 0.0])),
        ("close", Eye::looking([0.6, 1.3, 1.5], [0.0, 1.0, 0.0])),
    ];
    for backend in [
        wgpu::Backends::VULKAN,
        wgpu::Backends::DX12,
        wgpu::Backends::METAL,
    ] {
        let Some(gpu) = Gpu::timed(backend) else {
            println!("{backend:?}: not measured, there is no adapter that tells the time");
            continue;
        };
        let info = &gpu.adapter;
        println!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
        let largest = gpu.device.limits().max_storage_buffer_binding_size;
        println!("  the largest buffer it binds: {} MB", largest >> 20);
        for (length, samples, bits) in [
            (MILLION, 1, 32),
            (MILLION, 1, 24),
            (MILLION, 1, 16),
            (MILLION, 4, 32),
            (2 * MILLION, 1, 32),
            (4 * MILLION, 1, 32),
        ] {
            let is_slow = info.device_type == wgpu::DeviceType::Cpu;
            if is_slow && (length, samples, bits) != (MILLION, 1, 32) {
                continue;
            }
            let painter = Painter::new(&gpu, samples);
            let (splats, harmonics) = capture(length);
            let scene = painter.scene(&gpu, &splats, &harmonics, 3, &slab());
            for (name, eye) in &eyes {
                let [project, sort, blend] = parts(&gpu, &painter, &scene, eye, bits);
                println!(
                    "  {length} {name}, {samples} samples, keys of {bits} bits: \
                     project {project:.2}, sort {sort:.2}, blend {blend:.2}, \
                     all {:.2} ms",
                    project + sort + blend
                );
                // The order of four million has three levels of sums.
                let order = gpu.read(&scene.order);
                let keys = order.as_chunks::<2>().0;
                let shift = 32 - bits;
                let is_sorted = (keys.iter()).is_sorted_by_key(|[key, at]| (key >> shift, *at));
                assert!(is_sorted);
                if let (Ok(dir), MILLION, 32) = (std::env::var("SPLAT_PICTURES"), length, bits) {
                    let picture = painter.paint(&gpu, &scene, eye, SIZE);
                    let mut ppm = format!("P6 {} {} 255\n", SIZE.0, SIZE.1).into_bytes();
                    ppm.extend(
                        gpu.picture(&picture)
                            .iter()
                            .flat_map(|[r, g, b, _]| [*r, *g, *b]),
                    );
                    let file = format!("{dir}/{:?}-{name}-{samples}.ppm", info.backend);
                    std::fs::write(file, ppm).unwrap();
                }
            }
        }
    }
}

/// What a no-go would mean.
#[test]
#[ignore = "says how fast this CPU is"]
fn a_million_are_sorted_on_the_cpu() {
    let (splats, _) = capture(MILLION);
    let mut times = Vec::new();
    for nth in 0..15 {
        let eye = [nth as f32 * 0.2 - 1.0, 1.5, 4.0];
        let began = Instant::now();
        let mut order: Vec<(u32, u32)> = (splats.iter().zip(0..))
            .map(|(splat, at)| {
                let to = [0, 1, 2].map(|i| splat.at[i] - eye[i]);
                (!crate::splats::dot(to, to).to_bits(), at)
            })
            .collect();
        let projected = began.elapsed();
        order.sort_unstable();
        times.push((began.elapsed(), projected));
        assert!(order.is_sorted());
    }
    times.sort();
    let (all, projected) = times[times.len() / 2];
    println!("on one thread: {all:?}, of which {projected:?} are for the distances");
    println!("and 8 MB to upload");
}
