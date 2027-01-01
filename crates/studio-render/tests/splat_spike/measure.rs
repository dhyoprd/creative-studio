//! How long a million Gaussians take, for the ticket.

use std::f32::consts::TAU;
use std::time::Instant;

use crate::gpu::Gpu;
use crate::sort::Sort;
use crate::splats::{Gaussian, Painter, View, cross, halves, unit, words};
use crate::{Random, expected, sorted};

const MILLION: usize = 1_000_000;
const SIZE: (u32, u32) = (1920, 1080);

/// Made up, and as near to a capture of a room as that goes: flakes of 4 to 16 mm
/// on a ball and on the floor beneath it, and one in a hundred from 5 to 40 cm
/// in the distance all around. With harmonics of the third degree.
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
        let (at, size, colour) = match nth % 100 {
            0 => {
                let turn = random.share() * TAU;
                let far = 4.0 + 8.0 * random.share();
                let at = [far * turn.cos(), 5.0 * random.share(), far * turn.sin()];
                (at, 0.05 + 0.35 * random.share(), [0.1, 0.12, 0.18])
            }
            _ => (at, size, colour),
        };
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

/// In milliseconds: projecting, sorting and blending as the GPU has it, and by
/// the clock from the first command to when the GPU is done, which is with what
/// this makes anew for every picture. Each is the middle of several. The first
/// three are 0 where the GPU has no time to tell.
fn parts(
    gpu: &Gpu,
    painter: &Painter,
    drawn: &crate::splats::Drawn,
    eye: &View,
    bits: u32,
) -> [f64; 4] {
    let targets = painter.targets(gpu, SIZE);
    let tells = gpu.device.features();
    let times = tells.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
        gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 6,
        })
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
        let began = Instant::now();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        painter.encode(
            gpu,
            drawn,
            eye,
            &targets,
            bits,
            times.as_ref(),
            &mut encoder,
        );
        if let Some(times) = &times {
            encoder.resolve_query_set(times, 0..6, &resolved, 0);
        }
        encoder.copy_buffer_to_buffer(&resolved, 0, &readback, 0, 48);
        gpu.queue.submit([encoder.finish()]);
        let words = gpu.mapped(&readback);
        let clock = began.elapsed().as_secs_f64() * 1e3;
        let ticks: Vec<u64> = (words.as_chunks::<2>().0.iter())
            .map(|[low, high]| u64::from(*low) | u64::from(*high) << 32)
            .collect();
        let period = f64::from(gpu.queue.get_timestamp_period()) / 1e6;
        let [project, sort, blend] =
            [0, 2, 4].map(|at| ticks[at + 1].saturating_sub(ticks[at]) as f64 * period);
        all.push([project, sort, blend, clock]);
    }
    [0, 1, 2, 3].map(|part| {
        let mut part: Vec<f64> = all.iter().map(|times| times[part]).collect();
        part.sort_by(f64::total_cmp);
        part[part.len() / 2]
    })
}

#[test]
#[ignore = "takes hardware, and says how fast that is"]
fn a_million_gaussians_are_measured() {
    let eyes = [
        ("whole", View::looking([2.4, 1.9, 3.6], [0.0, 0.8, 0.0])),
        ("close", View::looking([0.6, 1.3, 1.5], [0.0, 1.0, 0.0])),
    ];
    let mut first: Vec<(String, Vec<[f32; 4]>)> = Vec::new();
    for backend in [
        wgpu::Backends::VULKAN,
        wgpu::Backends::DX12,
        wgpu::Backends::METAL,
    ] {
        let gpu = match Gpu::timed(backend) {
            Ok(gpu) => gpu,
            Err(why) => {
                println!("{backend:?}: not measured: {why}");
                continue;
            }
        };
        let info = &gpu.adapter;
        println!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
        let largest = gpu.device.limits().max_storage_buffer_binding_size;
        println!("  the largest buffer it binds: {} MB", largest >> 20);
        // Enough for a third level of sums.
        let mut random = Random(5);
        let keys: Vec<u32> = (0..5 * MILLION).map(|_| random.next()).collect();
        assert!(sorted(&gpu, &Sort::new(&gpu), &keys) == expected(&keys));
        println!("  five million sorted as on the CPU");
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
            if (length * words(3) * 4) as u64 > largest {
                println!("  {length}: not measured: its harmonics are more than it binds");
                continue;
            }
            let painter = Painter::new(&gpu, samples);
            let (splats, harmonics) = capture(length);
            let drawn = painter.drawn(&gpu, &splats, &harmonics, 3, &slab());
            for (name, eye) in &eyes {
                let [project, sort, blend, clock] = parts(&gpu, &painter, &drawn, eye, bits);
                println!(
                    "  {length} {name}, {samples} samples, keys of {bits} bits: \
                     project {project:.2}, sort {sort:.2}, blend {blend:.2}, \
                     all {:.2} ms, by the clock {clock:.2}",
                    project + sort + blend
                );
                let order = gpu.read(&drawn.order);
                let keys = order.as_chunks::<2>().0;
                let shift = 32 - bits;
                let is_sorted = (keys.windows(2))
                    .all(|two| (two[0][0] >> shift, two[0][1]) < (two[1][0] >> shift, two[1][1]));
                let mut there = vec![false; length];
                keys.iter().for_each(|[_, at]| there[*at as usize] = true);
                assert!(is_sorted && there.iter().all(|there| *there));
                if length != MILLION {
                    continue;
                }
                let picture = gpu.picture(&painter.paint_by(&gpu, &drawn, eye, SIZE, bits));
                let kind = format!("{name}-{samples}");
                match first.iter().find(|(other, _)| *other == kind) {
                    Some((_, other)) => println!("    {}", difference(other, &picture)),
                    None => first.push((kind.clone(), picture.clone())),
                }
                if let Ok(dir) = std::env::var("SPLAT_PICTURES") {
                    let mut ppm = format!("P6 {} {} 255\n", SIZE.0, SIZE.1).into_bytes();
                    let level = |share: f32| (share.clamp(0.0, 1.0) * 255.0).round() as u8;
                    ppm.extend(
                        picture
                            .iter()
                            .flat_map(|[r, g, b, _]| [*r, *g, *b].map(level)),
                    );
                    let file = format!("{dir}/{:?}-{kind}-{bits}.ppm", info.backend);
                    std::fs::write(file, ppm).unwrap();
                }
            }
        }
    }
}

/// How far `picture` is from the first one of its kind, which the first system
/// sorted by 32 bits, in 255ths.
fn difference(first: &[[f32; 4]], picture: &[[f32; 4]]) -> String {
    let away = first.iter().zip(picture).map(|(a, b)| {
        let away = [0, 1, 2].map(|i| (a[i].min(1.0) - b[i].min(1.0)).abs() * 255.0);
        away.into_iter().fold(0.0, f32::max)
    });
    let away: Vec<f32> = away.collect();
    let most = away.iter().copied().fold(0.0, f32::max);
    let mean = away.iter().sum::<f32>() / away.len() as f32;
    let many = away.iter().filter(|away| **away > 2.0).count();
    format!("from the first: at most {most:.1}, {mean:.4} on average, {many} pixels over 2")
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
    let gpu = Gpu::shared();
    let order: Vec<u32> = (0..MILLION as u32 * 2).collect();
    let mut times: Vec<_> = (0..15)
        .map(|_| {
            let began = Instant::now();
            let uploaded = gpu.holding(order.iter().copied());
            gpu.queue.submit([]);
            let wait = wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            };
            gpu.device.poll(wait).unwrap();
            drop(uploaded);
            began.elapsed()
        })
        .collect();
    times.sort();
    println!("and {:?} to give them to {}", times[7], gpu.adapter.name);
}
