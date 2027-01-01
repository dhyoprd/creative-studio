//! What the decoder of 3D Assets hands on of splats, one of which is in every
//! format that is read. Which of them it accepts, and what it says of them, is
//! for `studio-3d`'s contract suite, whose fixtures these are.

use std::path::{Path, PathBuf};

use studio_core::Correction;
use studio_render::{Splat, ThreeD};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-3d/tests/fixtures")
        .join(name)
}

fn splat(file: &Path) -> Splat {
    match ThreeD::read(file).unwrap() {
        Some(ThreeD::Splat(splat)) => splat,
        other => panic!("expected a splat, got {other:?}"),
    }
}

/// How one Gaussian is in glTF's axes, whatever its file's are.
#[derive(Debug)]
struct Upright {
    position: [f64; 3],
    /// How it is spread, which says more than a turn: many are the same.
    covariance: [[f64; 3]; 3],
    opacity: f64,
    /// Green, along each of [`DIRECTIONS`].
    green: [f64; 4],
}

const DIRECTIONS: [[f64; 3]; 4] = [
    [0.6, 0.0, 0.8],
    [-0.48, 0.6, 0.64],
    [0.0, -1.0, 0.0],
    [0.28, 0.576, -0.768],
];

fn upright(splat: &Splat) -> Vec<Upright> {
    let Correction { rotation, scale } = splat.upright;
    assert_eq!(scale.value(), 1.0);
    let correction = matrix(rotation.map(|part| part.value()));
    let each = splat.harmonics.len() / splat.gaussians.len();
    let gaussians = splat.gaussians.iter().enumerate();
    let upright = gaussians.map(|(nth, gaussian)| {
        let turned = product(&correction, &matrix(gaussian.rotation.map(f64::from)));
        let along = |a: usize, b: usize| {
            let parts = gaussian.scale.iter().enumerate();
            parts.map(move |(i, side)| turned[a][i] * turned[b][i] * f64::from(side * side))
        };
        let green = DIRECTIONS.map(|d| {
            // As it is in the file, where the harmonics are.
            let d = [0, 1, 2].map(|i| (0..3).map(|j| correction[j][i] * d[j]).sum());
            let harmonics = splat.harmonics[nth * each..][..each].chunks(3);
            let parts = harmonics
                .zip(basis(d))
                .map(|(rgb, y)| f64::from(rgb[1]) * y);
            f64::from(gaussian.color[1]) + parts.sum::<f64>()
        });
        Upright {
            position: [0, 1, 2].map(|i| {
                let parts = correction[i].iter().zip(gaussian.position);
                parts.map(|(a, b)| a * f64::from(b)).sum()
            }),
            covariance: [0, 1, 2].map(|a| [0, 1, 2].map(|b| along(a, b).sum())),
            opacity: gaussian.opacity.into(),
            green,
        }
    });
    upright.collect()
}

/// Row by row.
fn matrix([x, y, z, w]: [f64; 4]) -> [[f64; 3]; 3] {
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

fn product(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    a.map(|row| [0, 1, 2].map(|i| (0..3).map(|j| row[j] * b[j][i]).sum()))
}

/// The harmonics of degrees 1 to 3 along `d`, by what `KHR_gaussian_splatting`
/// has of them.
fn basis([x, y, z]: [f64; 3]) -> [f64; 15] {
    let (two, three) = (1.092_548_430_592_079, 0.457_045_799_464_465_7);
    [
        -0.488_602_511_902_919_9 * y,
        0.488_602_511_902_919_9 * z,
        -0.488_602_511_902_919_9 * x,
        two * x * y,
        -two * y * z,
        0.315_391_565_252_52 * (3.0 * z * z - 1.0),
        -two * x * z,
        two / 2.0 * (x * x - y * y),
        -0.590_043_589_926_643_5 * y * (3.0 * x * x - y * y),
        2.890_611_442_640_554 * x * y * z,
        -three * y * (5.0 * z * z - 1.0),
        0.373_176_332_590_115_4 * z * (5.0 * z * z - 3.0),
        -three * x * (5.0 * z * z - 1.0),
        1.445_305_721_320_277 * z * (x * x - y * y),
        -0.590_043_589_926_643_5 * x * (x * x - 3.0 * y * y),
    ]
}

/// How far what a format holds may be off.
struct Off {
    position: f64,
    /// As a share of the largest.
    covariance: f64,
    opacity: f64,
    green: f64,
}

fn assert_alike(name: &str, found: &Splat, expected: &[Upright], off: &Off) {
    let found = upright(found);
    assert_eq!(found.len(), expected.len(), "{name}");
    for (nth, (found, expected)) in found.iter().zip(expected).enumerate() {
        let near = |what: &str, found: &[f64], expected: &[f64], off: f64| {
            for (a, b) in found.iter().zip(expected) {
                assert!(
                    (a - b).abs() <= off,
                    "{name}, {what} of {nth}: {found:?} is not {expected:?}"
                );
            }
        };
        near(
            "position",
            &found.position,
            &expected.position,
            off.position,
        );
        let largest = expected.covariance.as_flattened();
        let largest = largest.iter().copied().fold(0.0, f64::max);
        near(
            "covariance",
            found.covariance.as_flattened(),
            expected.covariance.as_flattened(),
            off.covariance * largest,
        );
        near(
            "opacity",
            &[found.opacity],
            &[expected.opacity],
            off.opacity,
        );
        near("green", &found.green, &expected.green, off.green);
    }
}

/// By the numbers that `make.py` has.
#[test]
fn a_ply_decodes_to_what_was_trained() {
    let splat = splat(&fixture("splat.ply"));

    assert_eq!((splat.degree, splat.gaussians.len()), (3, 5));
    assert!(!splat.is_linear);
    assert_eq!(splat.harmonics.len(), 5 * 45);
    let second = splat.gaussians[1];
    assert_eq!(second.position, [1.0, 0.0, 0.0]);
    for (found, expected) in second.scale.iter().zip([0.02, 0.03, 0.04]) {
        assert!((found - expected).abs() < 1e-6);
    }
    let (sin, cos) = 0.8_f32.sin_cos();
    let turn = [2.0 * sin / 3.0, -sin / 3.0, 2.0 * sin / 3.0, cos];
    for (found, expected) in second.rotation.iter().zip(turn) {
        assert!((found - expected).abs() < 1e-6);
    }
    for (found, amount) in second.color.iter().zip([0.0, 0.4, 0.8]) {
        assert!((found - (0.5 + 0.282_094_8 * amount)).abs() < 1e-6);
    }
    assert!((second.opacity - 2.0 / 6.5).abs() < 1e-6);
    // Red, green and blue of its first harmonic, and then of its second.
    let harmonics = splat.harmonics[45..51].iter().map(|x| x.to_f32());
    for (found, expected) in harmonics.zip([0.2, -0.4, 0.1, -0.5, 0.0, 0.5]) {
        assert!((found - expected).abs() < 1e-3, "{found} is not {expected}");
    }
    let upright = upright(&splat);
    let positions = upright.iter().map(|gaussian| gaussian.position);
    let expected = [
        [0.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 2.0, 0.0],
        [0.0, 0.0, 3.0],
        [0.5, 0.25, -1.5],
    ];
    for (found, expected) in positions.zip(expected) {
        for (found, expected) in found.iter().zip(expected) {
            assert!((found - expected).abs() < 1e-6);
        }
    }
}

/// Whatever axes they are written in.
#[test]
fn the_same_splat_is_the_same_in_every_format() {
    let expected = upright(&splat(&fixture("splat.ply")));
    let exact = Off {
        position: 1e-6,
        covariance: 1e-5,
        opacity: 1e-6,
        green: 2e-3,
    };
    // 12 bits behind the point, scales to a sixteenth of a power of e, and a
    // byte for most of the rest.
    let packed = Off {
        position: 1.3e-4,
        covariance: 0.07,
        opacity: 2e-3,
        green: 0.02,
    };
    for (name, off) in [
        ("splat.glb", &exact),
        ("splat.spz", &packed),
        ("splat-2.spz", &packed),
        ("splat-3-z-up.spz", &packed),
        ("splat-4-left-handed.spz", &packed),
        ("splat-4-z-down-left-handed.spz", &packed),
    ] {
        let found = splat(&fixture(name));

        assert_eq!(found.degree, 3, "{name}");
        assert_alike(name, &found, &expected, off);
    }
}

/// The `.glb` at `name`, whose JSON is changed by `change`.
fn changed(name: &str, change: impl FnOnce(&mut serde_json::Value)) -> Splat {
    let glb = std::fs::read(fixture(name)).unwrap();
    let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let mut json = serde_json::from_slice(&glb[20..20 + length]).unwrap();
    change(&mut json);
    let mut json = json.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut changed = glb[..8].to_vec();
    let whole = glb.len() - length + json.len();
    for word in [whole, json.len()] {
        changed.extend((word as u32).to_le_bytes());
    }
    changed.extend(&glb[16..20]);
    changed.extend(json);
    changed.extend(&glb[20 + length..]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("changed.glb");
    std::fs::write(&file, changed).unwrap();
    splat(&file)
}

/// So is one in a `.glb` whose node turns it back, moves it and makes it twice
/// as large, and so are two of them.
#[test]
fn a_node_places_a_splat_with_its_harmonics() {
    let expected = upright(&splat(&fixture("splat.glb")));
    // About the axis of 1, 2 and 2, by 2 radians.
    let (sin, cos) = 1.0_f64.sin_cos();
    let turn = [sin / 3.0, 2.0 * sin / 3.0, 2.0 * sin / 3.0, cos];

    let found = changed("splat.glb", |json| {
        json["nodes"] = serde_json::json!([
            {"mesh": 0},
            {"mesh": 0, "rotation": turn, "scale": [2.0, 2.0, 2.0], "translation": [1.0, 0.0, 5.0]},
        ]);
        json["scenes"] = serde_json::json!([{"nodes": [0, 1]}]);
    });

    assert_eq!(found.gaussians.len(), 10);
    // Seen from where it was before, which is what the node undoes.
    let turned = matrix(turn);
    let back = |v: [f64; 3]| [0, 1, 2].map(|i| (0..3).map(|j| turned[j][i] * v[j]).sum::<f64>());
    let each = found.harmonics.len() / 10;
    for (nth, expected) in expected.iter().enumerate() {
        let gaussian = found.gaussians[5 + nth];
        let [x, y, z] = gaussian.position.map(f64::from);
        let position = back([x - 1.0, y, z - 5.0]).map(|side| side / 2.0);
        for (found, expected) in position.iter().zip(expected.position) {
            assert!((found - expected).abs() < 1e-6, "{nth} is at {position:?}");
        }
        let harmonics = &found.harmonics[(5 + nth) * each..][..each];
        for (d, expected) in DIRECTIONS.iter().zip(expected.green) {
            let d = [0, 1, 2].map(|i| (0..3).map(|j| turned[i][j] * d[j]).sum());
            let parts = harmonics.chunks(3).zip(basis(d));
            let parts = parts.map(|(rgb, y)| f64::from(rgb[1]) * y);
            let green = f64::from(gaussian.color[1]) + parts.sum::<f64>();
            assert!(
                (green - expected).abs() < 2e-3,
                "{nth}: {green} is not {expected}"
            );
        }
        let own = matrix(gaussian.rotation.map(f64::from));
        let axis = |side: usize| back([0, 1, 2].map(|i| own[i][side]));
        for (a, row) in expected.covariance.iter().enumerate() {
            for (b, expected) in row.iter().enumerate() {
                let parts = (0..3).map(|side| {
                    let size = f64::from(gaussian.scale[side]) / 2.0;
                    axis(side)[a] * axis(side)[b] * size * size
                });
                assert!((parts.sum::<f64>() - expected).abs() < 1e-8);
            }
        }
    }
}

/// Which decides how they are blended.
#[test]
fn colours_that_are_amounts_of_light_are_known() {
    let found = changed("splat-degree-2.glb", |json| {
        let extensions = &mut json["meshes"][0]["primitives"][0]["extensions"];
        extensions["KHR_gaussian_splatting"]["colorSpace"] = "lin_rec709_display".into();
    });

    assert!(found.is_linear);
    assert_eq!(found.degree, 2);
    assert_eq!(found.harmonics.len(), 5 * 24);
}
