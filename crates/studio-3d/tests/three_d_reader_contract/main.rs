//! The `ThreeDReader` contract suite (ADR-0025): what whoever reads 3D media
//! must do, checked through the core trait alone.
//!
//! The fixtures come from `tests/fixtures/make.py`. The chair is 0.5 m wide and
//! deep and 1 m high, of 24 triangles in two materials, and is placed twice: the
//! second time half as large and a metre to the right. Damaged ones are made
//! here, out of good ones.

mod splats;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use studio_core::{BoundingBox, MediaError, MediaSpec, MeshSpec, Millionths, ThreeDReader};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn corner(metres: [f64; 3]) -> [Millionths; 3] {
    metres.map(|metres| Millionths::new(metres).unwrap())
}

fn chair() -> MeshSpec {
    MeshSpec {
        triangles: 48,
        materials: 2,
        bounds: BoundingBox {
            from: corner([-0.25, 0.0, -0.25]),
            to: corner([1.125, 1.0, 0.25]),
        },
        animated: false,
    }
}

fn mesh(reader: &dyn ThreeDReader, file: &Path) -> MeshSpec {
    let found = reader.inspect(file).unwrap().expect("it is 3D media");
    match found {
        MediaSpec::Mesh(mesh) => mesh,
        other => panic!("expected a mesh, got {other:?}"),
    }
}

/// Why `reader` refuses `bytes`, as a file whose name says nothing.
fn refused(reader: &dyn ThreeDReader, bytes: &[u8]) -> MediaError {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    std::fs::write(&file, bytes).unwrap();
    match reader.inspect(&file) {
        Err(error) => error,
        Ok(found) => panic!("expected a refusal, got {found:?}"),
    }
}

fn reason(error: &MediaError) -> String {
    match error {
        MediaError::Unsupported { reason } | MediaError::Decode { reason } => reason.clone(),
        other => panic!("expected a reason about the file, got {other:?}"),
    }
}

/// The JSON of the `.glb` at `name`, changed by `change`, in a `.glb` again.
fn changed(name: &str, change: impl FnOnce(&mut Value)) -> Vec<u8> {
    let glb = std::fs::read(fixture(name)).unwrap();
    let word = |at: usize| u32::from_le_bytes(glb[at..at + 4].try_into().unwrap()) as usize;
    let end = 20 + word(12);
    let mut json: Value = serde_json::from_slice(&glb[20..end]).unwrap();
    change(&mut json);
    glb_of(&json, &glb[end + 8..])
}

fn glb_of(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut json = json.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let length = 12 + 8 + json.len() + 8 + bin.len();
    let mut glb = b"glTF".to_vec();
    for word in [2, length, json.len(), 0x4E4F_534A] {
        glb.extend((word as u32).to_le_bytes());
    }
    glb.extend(json);
    for word in [bin.len(), 0x004E_4942] {
        glb.extend((word as u32).to_le_bytes());
    }
    glb.extend(bin);
    glb
}

/// What it says of itself is exact, and the same however it is packed.
fn every_accepted_form_is_described(reader: &dyn ThreeDReader) {
    for name in ["chair.glb", "chair-embedded.gltf"] {
        assert_eq!(mesh(reader, &fixture(name)), chair(), "{name}");
    }
    // Draco and quantization move a corner by less than a millimetre.
    for name in [
        "chair-draco.glb",
        "chair-draco-sequential.glb",
        "chair-meshopt.glb",
        "chair-meshopt-filtered.glb",
        "chair-quantized.glb",
    ] {
        let found = mesh(reader, &fixture(name));

        assert_eq!((found.triangles, found.materials), (48, 2), "{name}");
        let corners = [
            (found.bounds.from, chair().bounds.from),
            (found.bounds.to, chair().bounds.to),
        ];
        for (found, expected) in corners {
            for (found, expected) in found.iter().zip(expected) {
                let off = (found.value() - expected.value()).abs();
                assert!(off < 0.001, "{name}: {found:?} is not {expected:?}");
            }
        }
    }
}

/// Strips, fans, no indices and sparse accessors all draw, and a line doesn't.
fn every_way_to_write_a_triangle_counts(reader: &dyn ThreeDReader) {
    let found = mesh(reader, &fixture("shapes.glb"));

    assert_eq!((found.triangles, found.materials), (5, 1));
    assert_eq!(found.bounds.from, corner([0.0, 0.0, 0.0]));
    assert_eq!(found.bounds.to, corner([2.0, 2.0, 0.0]));
}

/// Its joint makes it 2 m large, 1 m up. That it can move is only said.
fn what_hangs_on_joints_is_as_large_as_it_stands(reader: &dyn ThreeDReader) {
    let found = mesh(reader, &fixture("character.glb"));

    assert!(found.animated);
    assert_eq!(found.bounds.from, corner([-1.0, 0.0, -1.0]));
    assert_eq!(found.bounds.to, corner([1.0, 2.0, 1.0]));
}

/// The size at rest counts what the shapes of it that are switched on move, and
/// one node may have them as another doesn't.
fn a_shape_that_is_on_moves_it(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    let twice = changed("chair.glb", |json| {
        let mesh = &mut json["meshes"][0];
        for part in mesh["primitives"].as_array_mut().unwrap() {
            part["targets"] = json!([{"POSITION": part["attributes"]["POSITION"]}]);
        }
        mesh["weights"] = json!([1.0]);
        json["nodes"][1]["weights"] = json!([0.0]);
    });
    std::fs::write(&file, twice).unwrap();

    let found = mesh(reader, &file);

    assert_eq!(found.triangles, 48);
    assert_eq!(found.bounds.from, corner([-0.5, 0.0, -0.5]));
    assert_eq!(found.bounds.to, corner([1.125, 2.0, 0.5]));
}

/// An extension may animate what no reader without it can name.
fn an_animation_of_something_unknown_is_only_said(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    let lit = changed("character.glb", |json| {
        let pointer = json!({"pointer": "/materials/0/emissiveFactor"});
        json["extensionsUsed"] = json!(["KHR_animation_pointer"]);
        json["animations"][0]["channels"][0]["target"] = json!({
            "path": "pointer",
            "extensions": {"KHR_animation_pointer": pointer},
        });
    });
    std::fs::write(&file, lit).unwrap();

    assert!(mesh(reader, &file).animated);
}

/// What lost its picture shows none, and the rest is as it was.
fn a_texture_without_a_picture_is_no_reason(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset");
    let lost = changed("chair.glb", |json| json["textures"] = json!([{}]));
    std::fs::write(&file, lost).unwrap();

    assert_eq!(mesh(reader, &file), chair());
}

/// Only what is 3D is this reader's. Whatever else there is, others read.
fn what_is_not_three_d_is_left_to_others(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let others: [&[u8]; 6] = [
        b"",
        b"RIFF\x24\0\0\0WAVEfmt ",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
        b"{\"name\": \"no glTF\"}",
        b"once upon a time\nthere was a file",
        b"PK\x03\x04 a folder of texts",
    ];
    for bytes in others {
        let file = dir.path().join("asset.glb");
        std::fs::write(&file, bytes).unwrap();

        assert_eq!(reader.inspect(&file), Ok(None), "{bytes:?}");
        assert_eq!(reader.packed(&file), Ok(None), "{bytes:?}");
    }
    let missing = reader.inspect(&dir.path().join("missing.glb"));
    assert!(matches!(missing, Err(MediaError::Unreadable { .. })));
}

/// By what is in them, as a name can be wrong.
fn other_formats_are_refused_with_what_works(reader: &dyn ThreeDReader) {
    let gaussian = |index: u8| {
        let place = [f32::from(index), 0.5, -2.0, 0.01, 0.02, 0.01];
        let mut bytes: Vec<u8> = place.iter().flat_map(|x| x.to_le_bytes()).collect();
        bytes.extend([200, 100, 50, 255, 255, 128, 128, 128]);
        bytes
    };
    let splat: Vec<u8> = (0..8).flat_map(gaussian).collect();
    let others: [(&str, &[u8]); 8] = [
        ("FBX", b"Kaydara FBX Binary  \0\x1a\0"),
        ("FBX", b"; FBX 7.7.0 project file\n"),
        ("USDZ", b"PK\x03\x04\x0a\0\0\0\0\0\0\0\0\0chair.usdc"),
        ("USD", b"#usda 1.0\n"),
        ("SOG", b"PK\x03\x04\x0a\0\0\0\0\0\0\0\0\0meta.json"),
        ("OBJ", b"# made by hand\nmtllib chair.mtl\no chair\n"),
        ("OBJ", b"v 0.0 1.0 2.0\nv 1.0 1.0 2.0\n"),
        (".splat", &splat),
    ];
    for (format, bytes) in others {
        let refusal = refused(reader, bytes);

        assert!(matches!(refusal, MediaError::Unsupported { .. }));
        let reason = reason(&refusal);
        assert!(reason.contains(format), "{format}: {reason}");
        assert!(
            reason.contains(".glb, .gltf, .ply and .spz"),
            "{format}: {reason}"
        );
    }
}

fn what_it_cannot_do_without_is_named(reader: &dyn ThreeDReader) {
    let basis = changed("chair.glb", |json| {
        json["extensionsRequired"] = json!(["KHR_texture_basisu"]);
        json["textures"] = json!([{"extensions": {"KHR_texture_basisu": {"source": 0}}}]);
    });
    let instances = changed("chair.glb", |json| {
        json["extensionsRequired"] = json!(["EXT_mesh_gpu_instancing"]);
    });
    let first = changed("chair.glb", |json| json["asset"]["version"] = json!("1.0"));
    let lines = changed("shapes.glb", |json| {
        for part in json["meshes"][0]["primitives"].as_array_mut().unwrap() {
            part["mode"] = json!(1);
        }
    });
    let picture = changed("chair.glb", |json| {
        json["images"][0]["bufferView"] = json!(1);
    });
    for (glb, expected) in [
        (basis, "PNG, JPEG or WebP"),
        (instances, "EXT_mesh_gpu_instancing"),
        (first, "glTF 1.0"),
        (lines, "no triangle"),
        (picture, "neither PNG, JPEG nor WebP"),
    ] {
        let refusal = refused(reader, &glb);

        assert!(matches!(refusal, MediaError::Unsupported { .. }));
        let reason = reason(&refusal);
        assert!(reason.contains(expected), "{expected}: {reason}");
    }
}

/// Trellis 2 makes such meshes, with no other picture beside the WebP.
fn pictures_that_only_an_extension_names_are_read(reader: &dyn ThreeDReader) {
    let picture = "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAUAAAAdQvCIXpf+BiOh/AAA=";
    let webp = changed("chair.glb", |json| {
        json["extensionsUsed"] = json!(["EXT_texture_webp"]);
        json["extensionsRequired"] = json!(["EXT_texture_webp"]);
        json["images"] = json!([{"uri": picture}]);
        json["textures"] = json!([{"extensions": {"EXT_texture_webp": {"source": 0}}}]);
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("chair.glb");
    std::fs::write(&file, webp).unwrap();

    assert_eq!(mesh(reader, &file), chair());
}

/// A file that ends early is never taken for a smaller one.
fn what_is_cut_short_is_damaged(reader: &dyn ThreeDReader) {
    for name in ["chair.glb", "chair-draco.glb", "chair-meshopt-filtered.glb"] {
        let glb = std::fs::read(fixture(name)).unwrap();
        for length in (4..glb.len()).step_by(97) {
            let refusal = refused(reader, &glb[..length]);
            assert!(
                matches!(refusal, MediaError::Decode { .. }),
                "{name} at {length}: {refusal:?}"
            );
        }
    }
}

/// Nor is a `.gltf`, which is text, taken for something else.
fn a_text_that_is_cut_short_is_damaged(reader: &dyn ThreeDReader) {
    let gltf = std::fs::read(fixture("chair-embedded.gltf")).unwrap();

    for length in (20..gltf.len()).step_by(97) {
        let refusal = refused(reader, &gltf[..length]);
        assert!(
            matches!(refusal, MediaError::Decode { .. }),
            "at {length}: {refusal:?}"
        );
    }
}

/// Whatever one byte of a packed part is, it is refused or read, and no more
/// than that happens.
fn a_changed_byte_does_no_harm(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("asset.glb");
    for name in ["chair-draco.glb", "chair-meshopt-filtered.glb"] {
        let glb = std::fs::read(fixture(name)).unwrap();
        for at in (20..glb.len()).step_by(13) {
            let mut glb = glb.clone();
            glb[at] ^= 0x5A;
            std::fs::write(&file, glb).unwrap();
            let _ = reader.inspect(&file);
        }
    }
}

/// Numbers that lie are found out before any memory is set aside for them.
fn counts_and_places_that_lie_are_refused(reader: &dyn ThreeDReader) {
    type Lie = fn(&mut Value);
    let lies: [(&str, Lie); 12] = [
        ("more elements than bytes", |json| {
            json["accessors"][0]["count"] = json!(4_000_000_000_u64);
        }),
        ("the most elements there can be", |json| {
            json["accessors"][0]["count"] = json!(u64::MAX);
        }),
        ("nothing but zeros, without end", |json| {
            let accessor = json["accessors"][0].as_object_mut().unwrap();
            accessor.remove("bufferView");
            accessor.insert("count".to_owned(), json!(4_000_000_000_u64));
        }),
        ("a view that ends outside", |json| {
            json["bufferViews"][1]["byteLength"] = json!(1_000_000);
        }),
        ("a view that starts outside", |json| {
            json["bufferViews"][1]["byteOffset"] = json!(u64::MAX - 4);
        }),
        ("a buffer that is longer than it is", |json| {
            json["buffers"][0]["byteLength"] = json!(1_000_000);
        }),
        ("an accessor that isn't there", |json| {
            json["meshes"][0]["primitives"][0]["indices"] = json!(99);
        }),
        ("a mesh that isn't there", |json| {
            json["nodes"][0]["mesh"] = json!(7)
        }),
        ("a node in itself", |json| {
            json["nodes"][0]["children"] = json!([0])
        }),
        ("nodes in a circle", |json| {
            json["nodes"][0]["children"] = json!([1]);
            json["nodes"][1]["children"] = json!([0]);
        }),
        ("fewer normals than corners", |json| {
            json["accessors"][1]["count"] = json!(3);
        }),
        ("a chair a light year away", |json| {
            json["nodes"][0]["translation"] = json!([1e16, 0.0, 0.0]);
        }),
    ];
    for (lie, tell) in lies {
        let refusal = refused(reader, &changed("chair.glb", tell));

        assert!(!reason(&refusal).is_empty(), "{lie}");
    }
    // An index to a corner that isn't there, in the bytes themselves.
    let mut glb = std::fs::read(fixture("chair.glb")).unwrap();
    let json_length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(&glb[20..20 + json_length]).unwrap();
    let indices = json["bufferViews"][4]["byteOffset"].as_u64().unwrap() as usize;
    glb[20 + json_length + 8 + indices..][..2].copy_from_slice(&999_u16.to_le_bytes());
    assert!(reason(&refused(reader, &glb)).contains("999"));
}

/// Few bytes that unpack to more than fits are refused by what is the most.
fn what_is_over_a_limit_is_refused_with_it(reader: &dyn ThreeDReader) {
    let many = changed("chair.glb", |json| {
        let chair = json!({"mesh": 0});
        let nodes = vec![chair; 200_001];
        json["nodes"] = json!(nodes);
    });
    let refusal = reason(&refused(reader, &many));
    assert!(refusal.contains("at most 200000"), "{refusal}");

    // 48 triangles in each of 150,000 places, times three.
    let everywhere = changed("chair.glb", |json| {
        let parts = json["meshes"][0]["primitives"].as_array().unwrap().clone();
        let parts: Vec<Value> = std::iter::repeat_n(parts, 3).flatten().collect();
        json["meshes"][0]["primitives"] = json!(parts);
        json["nodes"] = json!(vec![json!({"mesh": 0}); 150_000]);
        json["scenes"] = json!([{"nodes": (0..150_000).collect::<Vec<u32>>()}]);
    });
    let refusal = reason(&refused(reader, &everywhere));
    assert!(refusal.contains("more than 10 million"), "{refusal}");

    // A strip of nothing but zeros, which takes no bytes.
    let strip = changed("shapes.glb", |json| {
        let accessor = json["accessors"][0].as_object_mut().unwrap();
        accessor.remove("bufferView");
        accessor.insert("count".to_owned(), json!(170_000_000));
    });
    let refusal = reason(&refused(reader, &strip));
    assert!(refusal.contains("10 million triangles"), "{refusal}");

    // Lines are never drawn, so nothing of them counts but how many they are.
    let lines = changed("shapes.glb", |json| {
        let line = json["meshes"][0]["primitives"][2].clone();
        json["meshes"][0]["primitives"] = json!(vec![line; 1001]);
        json["nodes"] = json!(vec![json!({"mesh": 0}); 1000]);
        json["scenes"] = json!([{"nodes": (0..1000).collect::<Vec<u32>>()}]);
    });
    let refusal = reason(&refused(reader, &lines));
    assert!(refusal.contains("1 million parts"), "{refusal}");
}

/// Whoever reads it, and whatever it is that it says.
fn a_description_that_is_too_long_is_refused(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("chair.gltf");
    let lists = "{\"a\":1},".repeat(4_000_001);
    let long = format!(
        "{{\"asset\":{{\"version\":\"2.0\"}},\"buffers\":[{{\"uri\":\"a.bin\"}}],\"images\":[{lists}{{}}]}}"
    );
    std::fs::write(&file, long).unwrap();

    for refusal in [
        reader.inspect(&file).unwrap_err(),
        reader.packed(&file).unwrap_err(),
    ] {
        let refusal = reason(&refusal);
        assert!(refusal.contains("more than 4 million values"), "{refusal}");
    }
}

/// One file holds all of it, and nothing in it has changed but where it is.
fn a_gltf_in_parts_is_packed_without_loss(reader: &dyn ThreeDReader) {
    let source = fixture("chair/chair.gltf");

    let packed = reader.packed(&source).unwrap().expect("it has parts");

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("packed");
    std::fs::write(&file, &packed).unwrap();
    assert_eq!(mesh(reader, &file), chair());
    assert_eq!(reader.packed(&file), Ok(None), "it is complete by now");
    let word = |at: usize| u32::from_le_bytes(packed[at..at + 4].try_into().unwrap()) as usize;
    let end = 20 + word(12);
    let json: Value = serde_json::from_slice(&packed[20..end]).unwrap();
    let bin = &packed[end + 8..];
    let original: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    for same in [
        "asset",
        "accessors",
        "materials",
        "meshes",
        "nodes",
        "extras",
    ] {
        assert_eq!(json[same], original[same], "{same}");
    }
    let view = |index: usize| {
        let view = &json["bufferViews"][index];
        let number = |name: &str| view[name].as_u64().unwrap() as usize;
        assert_eq!(number("buffer"), 0);
        &bin[number("byteOffset")..][..number("byteLength")]
    };
    let seat = std::fs::read(fixture("chair/parts/seat.bin")).unwrap();
    let back = std::fs::read(fixture("chair/parts/back.bin")).unwrap();
    let views = original["bufferViews"].as_array().unwrap();
    for (index, before) in views.iter().enumerate() {
        let number = |name: &str| before[name].as_u64().unwrap() as usize;
        let part = [&seat, &back][number("buffer")];
        let bytes = &part[number("byteOffset")..][..number("byteLength")];
        assert_eq!(view(index), bytes, "view {index}");
    }
    let picture = &json["images"][0];
    assert_eq!(picture["mimeType"], "image/png");
    let picture = picture["bufferView"].as_u64().unwrap() as usize;
    let original = std::fs::read(fixture("chair/wood grain.png")).unwrap();
    assert_eq!(view(picture), original);
}

/// What one buffer can't say of each of its parts is kept beside it, and so is
/// a picture for programs that know more.
fn nothing_said_of_a_part_is_lost(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let source = std::fs::read(fixture("chair/chair.gltf")).unwrap();
    let mut json: Value = serde_json::from_slice(&source).unwrap();
    for part in ["seat", "back"] {
        let from = fixture("chair/parts").join(format!("{part}.bin"));
        std::fs::copy(from, dir.path().join(format!("{part}.bin"))).unwrap();
    }
    let picture = fixture("chair/wood grain.png");
    std::fs::copy(picture, dir.path().join("wood grain.png")).unwrap();
    std::fs::write(dir.path().join("wood.webp"), b"RIFF\x04\0\0\0WEBP").unwrap();
    json["buffers"][0]["uri"] = json!("seat.bin");
    json["buffers"][1]["uri"] = json!("back.bin");
    json["buffers"][1]["name"] = json!("back");
    let images = json["images"].as_array_mut().unwrap();
    images.push(json!({"uri": "wood.webp"}));
    json["textures"][0]["extensions"] = json!({"EXT_texture_webp": {"source": 1}});
    let file = dir.path().join("chair.gltf");
    std::fs::write(&file, json.to_string()).unwrap();

    let packed = reader.packed(&file).unwrap().expect("it has parts");

    let word = |at: usize| u32::from_le_bytes(packed[at..at + 4].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(&packed[20..20 + word(12)]).unwrap();
    let said = &json["buffers"][0]["extras"]["buffers"];
    assert_eq!(said, &json!([{}, {"name": "back"}]));
    assert_eq!(json["images"][1]["mimeType"], "image/webp");
    let file = dir.path().join("packed");
    std::fs::write(&file, &packed).unwrap();
    assert_eq!(mesh(reader, &file), chair());
}

/// A bare name is one in the folder that the program runs in. Every other file
/// of this suite is named from the root.
fn a_bare_name_has_a_folder_too(reader: &dyn ThreeDReader) {
    std::env::set_current_dir(fixture("chair")).unwrap();

    let packed = reader.packed(Path::new("chair.gltf"));

    assert!(matches!(packed, Ok(Some(_))), "{packed:?}");
}

fn a_part_outside_or_missing_is_refused_by_name(reader: &dyn ThreeDReader) {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("chair");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(dir.path().join("secret.bin"), [0; 2000]).unwrap();
    std::fs::write(folder.join("short.bin"), [0; 10]).unwrap();
    let source = std::fs::read(fixture("chair/chair.gltf")).unwrap();
    let outside = dir.path().join("secret.bin").display().to_string();
    for (uri, expected) in [
        ("../secret.bin", "below its own folder"),
        ("%2e%2e/secret.bin", "below its own folder"),
        ("..\\secret.bin", "below its own folder"),
        ("parts/../../secret.bin", "below its own folder"),
        (&outside, "below its own folder"),
        ("file:///etc/passwd", "below its own folder"),
        ("https://example.com/seat.bin", "below its own folder"),
        ("//example.com/seat.bin", "below its own folder"),
        ("seat.bin", "missing"),
        ("short.bin", "cut short"),
    ] {
        let mut json: Value = serde_json::from_slice(&source).unwrap();
        json["buffers"] = json!([{"uri": uri, "byteLength": 1756}, {"byteLength": 0}]);
        let file = folder.join("chair.gltf");
        std::fs::write(&file, json.to_string()).unwrap();

        let refusal = reason(&reader.packed(&file).unwrap_err());

        assert!(refusal.contains(expected), "{uri}: {refusal}");
        assert!(refusal.contains(uri), "{uri}: {refusal}");
        // And so is what wasn't packed first.
        let refusal = reason(&reader.inspect(&file).unwrap_err());
        assert!(refusal.contains(uri), "{uri}: {refusal}");
    }
}

macro_rules! contract_suite {
    ($name:ident, $reader:expr, $checks:path, [$($check:ident),* $(,)?]) => {
        mod $name {
            use $checks as checks;
            $(
                #[test]
                fn $check() {
                    checks::$check(&$reader);
                }
            )*
        }
    };
}

contract_suite!(
    studio_3d_reader,
    studio_3d::Reader,
    crate,
    [
        every_accepted_form_is_described,
        every_way_to_write_a_triangle_counts,
        what_hangs_on_joints_is_as_large_as_it_stands,
        a_shape_that_is_on_moves_it,
        an_animation_of_something_unknown_is_only_said,
        a_texture_without_a_picture_is_no_reason,
        what_is_not_three_d_is_left_to_others,
        other_formats_are_refused_with_what_works,
        what_it_cannot_do_without_is_named,
        pictures_that_only_an_extension_names_are_read,
        what_is_cut_short_is_damaged,
        a_text_that_is_cut_short_is_damaged,
        a_changed_byte_does_no_harm,
        counts_and_places_that_lie_are_refused,
        what_is_over_a_limit_is_refused_with_it,
        a_description_that_is_too_long_is_refused,
        a_gltf_in_parts_is_packed_without_loss,
        nothing_said_of_a_part_is_lost,
        a_bare_name_has_a_folder_too,
        a_part_outside_or_missing_is_refused_by_name,
    ]
);

contract_suite!(
    studio_3d_reader_of_splats,
    studio_3d::Reader,
    crate::splats,
    [
        every_form_is_described_and_stands_upright,
        what_is_no_splat_is_refused_with_what_it_is,
        versions_and_kernels_that_are_not_read_are_named,
        what_is_cut_short_is_damaged,
        a_changed_byte_does_no_harm,
        counts_that_lie_are_refused,
        what_unpacks_to_more_than_it_says_is_refused,
        a_splat_that_says_too_little_is_damaged,
        a_comment_may_be_in_any_encoding,
        parts_shown_again_and_again_are_refused,
        gaussians_that_make_no_sense_are_left_out,
        other_compressed_files_are_left_to_others,
    ]
);
