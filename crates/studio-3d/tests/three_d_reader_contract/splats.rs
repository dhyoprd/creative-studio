//! What the contract asks for of splats. One of five Gaussians is in every
//! format. Its makers' own tools wrote all but the `.ply`.

use std::io::{Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use studio_core::{BoundingBox, MediaError, MediaSpec, Millionths, SplatSpec, ThreeDReader};

use super::{changed, corner, fixture, reason, refused};

const TWO: [&str; 2] = ["splat.ply", "splat-2.spz"];

/// What `reader` finds of `bytes`, as a file whose name says nothing.
fn found(reader: &dyn ThreeDReader, bytes: &[u8]) -> SplatSpec {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    std::fs::write(&file, bytes).unwrap();
    splat(reader, &file).0
}

/// What `reader` finds in `file`, and the turn that makes it upright.
fn splat(reader: &dyn ThreeDReader, file: &Path) -> (SplatSpec, [f64; 4]) {
    let found = reader.inspect(file).unwrap().expect("it is 3D media");
    let MediaSpec::Splat(splat) = found else {
        panic!("expected a splat, got {found:?}");
    };
    assert_eq!(splat.upright.scale, Millionths::ONE);
    let turn = splat.upright.rotation.map(Millionths::value);
    (splat, turn)
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// `name` with `to` where it says `from`.
fn replaced(name: &str, from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut bytes = read(name);
    let at = bytes.windows(from.len()).position(|part| part == from);
    bytes.splice(
        at.expect("it says that")..at.unwrap() + from.len(),
        to.iter().copied(),
    );
    bytes
}

fn unzipped(name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    GzDecoder::new(&*read(name))
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn zipped(bytes: &[u8]) -> Vec<u8> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
    gzip.write_all(bytes).unwrap();
    gzip.finish().unwrap()
}

/// The size is as the file has it, and the turn is from there to glTF's axes.
pub(super) fn every_form_is_described_and_stands_upright(reader: &dyn ThreeDReader) {
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let about_z = ([-0.5, -2.0, -1.5], [1.0, 0.0, 3.0], [0.0, 0.0, 1.0, 0.0]);
    let about_y = ([-0.5, 0.0, -3.0], [1.0, 2.0, 1.5], [0.0, 1.0, 0.0, 0.0]);
    let none = ([-1.0, 0.0, -1.5], [0.5, 2.0, 3.0], [0.0, 0.0, 0.0, 1.0]);
    for (name, degree, (from, to, turn)) in [
        ("splat.ply", 3, about_z),
        ("splat-degree-0.ply", 0, about_z),
        ("splat.glb", 3, none),
        ("splat-degree-2.glb", 2, none),
        ("splat.spz", 3, about_y),
        ("splat-degree-1.spz", 1, about_y),
        ("splat-degree-0.spz", 0, about_y),
        ("splat-2.spz", 3, about_y),
        // Right, front, up.
        (
            "splat-3-z-up.spz",
            3,
            ([-0.5, -1.5, 0.0], [1.0, 3.0, 2.0], [0.0, half, half, 0.0]),
        ),
        // Right, up, front: as its mirror image, which has left, up, front.
        ("splat-4-left-handed.spz", 3, none),
        // Left, back, down, and so mirrored to right, back, down.
        (
            "splat-4-z-down-left-handed.spz",
            3,
            ([-0.5, -3.0, -2.0], [1.0, 1.5, 0.0], [0.0, half, -half, 0.0]),
        ),
    ] {
        let (splat, found) = splat(reader, &fixture(name));

        assert_eq!((splat.gaussians, splat.degree), (5, degree), "{name}");
        let bounds = BoundingBox {
            from: corner(from),
            to: corner(to),
        };
        assert_eq!(splat.bounds, bounds, "{name}");
        // The same turn has two quaternions.
        let along: f64 = found.iter().zip(turn).map(|(a, b)| a * b).sum();
        assert!((along.abs() - 1.0).abs() < 1e-5, "{name}: {found:?}");
    }
}

pub(super) fn what_is_no_splat_is_refused_with_what_it_is(reader: &dyn ThreeDReader) {
    let points = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\n\
        property float y\nproperty float z\nend_header\n\0\0\0\0\0\0\0\0\0\0\0\0";
    let mesh =
        b"ply\r\nformat binary_little_endian 1.0\r\nelement vertex 0\r\nproperty float x\r\n\
        element face 1\r\nproperty list uchar int vertex_indices\r\nend_header\r\n\0";
    let text = replaced("splat.ply", b"binary_little_endian", b"ascii");
    let fewer = replaced("splat.ply", b"property float f_rest_44\n", b"");
    let flat = replaced("splat.ply", b"property float scale_2\n", b"");
    let behind = replaced(
        "splat.ply",
        b"element vertex 5\n",
        b"element camera 1\nproperty float fov\nelement vertex 5\n",
    );
    let double = replaced("splat.ply", b"float scale_1", b"double scale_1");
    let both = changed("splat.glb", |json| {
        let part = json!({"attributes": {"POSITION": 0}, "mode": 0});
        let parts = json["meshes"][0]["primitives"].as_array_mut().unwrap();
        parts.push(part);
    });
    for (bytes, expected) in [
        (&points[..], "a cloud of points"),
        (&mesh[..], "a mesh"),
        (&text, "ascii"),
        (&read("splat.compressed.ply"), "compressed .ply"),
        (&fewer, "44 numbers"),
        (&flat, "flat"),
        (&behind, "before its vertices"),
        (&double, "double"),
        (&both, "both splats and meshes"),
    ] {
        let refusal = refused(reader, bytes);

        assert!(matches!(refusal, MediaError::Unsupported { .. }));
        let reason = reason(&refusal);
        assert!(reason.contains(expected), "{expected}: {reason}");
    }
}

pub(super) fn versions_and_kernels_that_are_not_read_are_named(reader: &dyn ThreeDReader) {
    let splatting = |name: &str, value: Value| {
        changed("splat.glb", |json| {
            let part = &mut json["meshes"][0]["primitives"][0];
            part["extensions"]["KHR_gaussian_splatting"][name] = value;
        })
    };
    let packed = json!({"KHR_gaussian_splatting_compression_spz_2": {"bufferView": 0}});
    let node = |node: Value| changed("splat.glb", |json| json["nodes"] = json!([node]));
    let compressed = changed("splat.glb", |json| {
        json["extensionsRequired"] = json!(["KHR_gaussian_splatting_compression_spz_2"]);
    });
    let mut first = unzipped("splat-2.spz");
    first[4] = 1;
    let mut later = read("splat.spz");
    later[4] = 5;
    for (bytes, expected) in [
        (zipped(&first), "version 1"),
        (later, "version 5"),
        (splatting("kernel", json!("cube")), "kernel cube"),
        (splatting("colorSpace", json!("rec2020")), "rec2020"),
        (splatting("projection", json!("fisheye")), "fisheye"),
        (splatting("sortingMethod", json!("zDepth")), "zDepth"),
        (
            splatting("extensions", packed),
            "KHR_gaussian_splatting_compression_spz_2",
        ),
        (compressed, "KHR_gaussian_splatting_compression_spz_2"),
        (node(json!({"mesh": 0, "scale": [1, 2, 1]})), "stretched"),
        (node(json!({"mesh": 0, "scale": [-1, 1, 1]})), "mirrored"),
    ] {
        let refusal = refused(reader, &bytes);

        assert!(matches!(refusal, MediaError::Unsupported { .. }));
        let reason = reason(&refusal);
        assert!(reason.contains(expected), "{expected}: {reason}");
    }
}

/// What the format asks for and isn't there is not taken for something else.
pub(super) fn a_splat_that_says_too_little_is_damaged(reader: &dyn ThreeDReader) {
    for name in ["kernel", "colorSpace"] {
        let less = changed("splat.glb", |json| {
            let part = &mut json["meshes"][0]["primitives"][0];
            let splatting = &mut part["extensions"]["KHR_gaussian_splatting"];
            splatting.as_object_mut().unwrap().remove(name);
        });
        let refusal = refused(reader, &less);

        assert!(matches!(refusal, MediaError::Decode { .. }));
        assert!(reason(&refusal).contains("doesn't say"), "{name}");
    }
}

/// A comment may be in whatever encoding its writer had.
pub(super) fn a_comment_may_be_in_any_encoding(reader: &dyn ThreeDReader) {
    let bytes = replaced(
        "splat.ply",
        b"element vertex",
        b"comment Jos\xE9\nelement vertex",
    );
    assert_eq!(found(reader, &bytes).gaussians, 5);
}

/// A few kilobytes name every part of a mesh in every node, which would be far
/// more than there is memory for.
pub(super) fn parts_shown_again_and_again_are_refused(reader: &dyn ThreeDReader) {
    let many = changed("splat.glb", |json| {
        for accessor in json["accessors"].as_array_mut().unwrap() {
            accessor.as_object_mut().unwrap().remove("bufferView");
            accessor["count"] = json!(1);
        }
        let part = json["meshes"][0]["primitives"][0].clone();
        json["meshes"][0]["primitives"] = json!(vec![part; 1100]);
        json["nodes"] = json!(vec![json!({"mesh": 0}); 1100]);
        json["scenes"] = json!([{"nodes": (0..1100).collect::<Vec<_>>()}]);
    });
    let refusal = reason(&refused(reader, &many));
    assert!(refusal.contains("more than 1 million parts"), "{refusal}");

    let long = changed("splat.glb", |json| {
        json["meshes"][0]["weights"] = json!(vec![0; 400_001]);
    });
    let refusal = reason(&refused(reader, &long));
    assert!(refusal.contains("more parts than are read"), "{refusal}");
}

/// A file that ends early is never taken for a smaller one.
pub(super) fn what_is_cut_short_is_damaged(reader: &dyn ThreeDReader) {
    for name in ["splat.ply", "splat.spz", "splat-3-z-up.spz", "splat.glb"] {
        let whole = read(name);
        for length in (4..whole.len()).step_by(7) {
            let refusal = refused(reader, &whole[..length]);
            assert!(
                matches!(refusal, MediaError::Decode { .. }),
                "{name} at {length}: {refusal:?}"
            );
        }
    }
}

/// Whatever one byte is, it is refused or read, and no more than that happens.
pub(super) fn a_changed_byte_does_no_harm(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    for name in ["splat.ply", "splat.spz", "splat-4-left-handed.spz"] {
        let whole = read(name);
        // Most of a long one is numbers, of which any is as good as another.
        for at in (0..whole.len()).step_by(whole.len().div_ceil(600)) {
            let mut bytes = whole.clone();
            bytes[at] ^= 0x5A;
            std::fs::write(&file, bytes).unwrap();
            let _ = reader.inspect(&file);
        }
    }
    let whole = unzipped("splat-3-z-up.spz");
    for at in 0..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x5A;
        std::fs::write(&file, zipped(&bytes)).unwrap();
        let _ = reader.inspect(&file);
    }
}

/// They are found out before any memory is set aside for them.
pub(super) fn counts_that_lie_are_refused(reader: &dyn ThreeDReader) {
    let counted = |bytes: &[u8], count: u32| {
        let mut bytes = bytes.to_vec();
        bytes[8..12].copy_from_slice(&count.to_le_bytes());
        bytes
    };
    let vertices = |count: &str| {
        let count = format!("element vertex {count}\n");
        replaced("splat.ply", b"element vertex 5\n", count.as_bytes())
    };
    let old = unzipped("splat-2.spz");
    for (bytes, expected) in [
        (vertices("6"), "there are fewer"),
        (vertices("18446744073709551615"), "at most 10 million"),
        (vertices("-1"), "no count"),
        (vertices("0"), "no Gaussian"),
        (counted(&read("splat.spz"), 6), "as long as no Gaussians"),
        (counted(&read("splat.spz"), u32::MAX), "at most 10 million"),
        (zipped(&counted(&old, 10_000_000)), "cut short"),
        (zipped(&counted(&old, u32::MAX)), "at most 10 million"),
    ] {
        let reason = reason(&refused(reader, &bytes));
        assert!(reason.contains(expected), "{expected}: {reason}");
    }
    let many = changed("splat.glb", |json| {
        for accessor in json["accessors"].as_array_mut().unwrap() {
            accessor.as_object_mut().unwrap().remove("bufferView");
            accessor["count"] = json!(10_000_001);
        }
    });
    let refusal = reason(&refused(reader, &many));
    assert!(refusal.contains("at most 10 million"), "{refusal}");
}

pub(super) fn what_unpacks_to_more_than_it_says_is_refused(reader: &dyn ThreeDReader) {
    // Some other program may have written a little behind it.
    let mut old = unzipped("splat-2.spz");
    old.extend([0; 1000]);
    assert_eq!(found(reader, &zipped(&old)).gaussians, 5);
    old.resize(40 << 20, 0);
    let bomb = zipped(&old);
    assert!(bomb.len() < 50_000);
    let refusal = reason(&refused(reader, &bomb));
    assert!(refusal.contains("far more than it says"), "{refusal}");

    // It says that it is of one fewer, in all that it says.
    let mut new = read("splat.spz");
    new[8] = 4;
    for (part, each) in [9, 1, 3, 3, 4, 45].into_iter().enumerate() {
        new[32 + part * 16 + 8..][..8].copy_from_slice(&(4_u64 * each).to_le_bytes());
    }
    let refusal = reason(&refused(reader, &new));
    assert!(refusal.contains("more than it says"), "{refusal}");
}

/// Training goes astray here and there. What is left stands.
pub(super) fn gaussians_that_make_no_sense_are_left_out(reader: &dyn ThreeDReader) {
    let splat = read("splat.ply");
    let data = splat.len() - 5 * 62 * 4;
    let without = |numbers: &[(usize, f32)]| {
        let mut bytes = splat.clone();
        for (gaussian, (place, number)) in numbers.iter().enumerate() {
            let at = data + (gaussian * 62 + place) * 4;
            bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
        }
        bytes
    };
    let (x, harmonic, scale) = (0, 20, 55);

    let left = found(
        reader,
        &without(&[
            (x, f32::NAN),
            (x, 1e20),
            (harmonic, f32::INFINITY),
            (scale, 90.0),
        ]),
    );

    assert_eq!(left.gaussians, 1);
    assert_eq!(left.bounds.from, corner([-0.5, -0.25, -1.5]));
    assert_eq!(left.bounds.to, left.bounds.from);
    let none = refused(reader, &without(&[(x, f32::NAN); 5]));
    assert!(reason(&none).contains("no Gaussian"));
}

pub(super) fn other_compressed_files_are_left_to_others(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset.spz");
    for bytes in [
        zipped(b"a text that somebody has packed"),
        zipped(b""),
        b"play".to_vec(),
    ] {
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(reader.inspect(&file), Ok(None));
    }
    for name in TWO {
        assert_eq!(reader.packed(&fixture(name)), Ok(None), "{name}");
    }
}
