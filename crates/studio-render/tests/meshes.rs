//! What the decoder of 3D Assets hands on to be drawn. Which of them it
//! accepts, and what it says of them, is for `studio-3d`'s contract suite,
//! whose fixtures these are.

use std::path::{Path, PathBuf};

use studio_render::{Mesh, ThreeD, Vertex};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-3d/tests/fixtures")
        .join(name)
}

fn mesh(name: &str) -> Mesh {
    read(&fixture(name))
}

fn read(file: &Path) -> Mesh {
    match ThreeD::read(file).unwrap() {
        Some(ThreeD::Mesh(mesh)) => mesh,
        other => panic!("expected a mesh, got {other:?}"),
    }
}

/// The `.glb` at `name` with `to`, which is no longer, where its JSON says
/// `from`.
fn changed(name: &str, from: &str, to: &str) -> Mesh {
    let glb = std::fs::read(fixture(name)).unwrap();
    let at = glb
        .windows(from.len())
        .position(|part| part == from.as_bytes());
    let at = at.expect("it says that");
    let mut changed = glb.clone();
    changed[at..at + from.len()].fill(b' ');
    changed[at..at + to.len()].copy_from_slice(to.as_bytes());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("changed.glb");
    std::fs::write(&file, changed).unwrap();
    read(&file)
}

/// The corners of every triangle, in an order that no packing changes.
fn corners(mesh: &Mesh) -> Vec<(Option<usize>, Vertex)> {
    let mut triangles = Vec::new();
    for surface in &mesh.surfaces {
        for triangle in surface.indices.chunks(3) {
            let mut corners: Vec<Vertex> = triangle
                .iter()
                .map(|corner| surface.vertices[*corner as usize])
                .collect();
            let place = |v: &Vertex| v.position.map(|x| (x * 200.0).round() as i32);
            // The same triangle may start at any of its corners.
            let first = (0..3)
                .min_by_key(|corner| place(&corners[*corner]))
                .unwrap();
            corners.rotate_left(first);
            let key: Vec<_> = corners.iter().map(place).collect();
            triangles.push((surface.material, key, corners));
        }
    }
    triangles.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let corners = triangles.into_iter();
    corners
        .flat_map(|(material, _, corners)| corners.into_iter().map(move |c| (material, c)))
        .collect()
}

fn near<const N: usize>(a: [f32; N], b: [f32; N], most: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= most)
}

/// From outside, the corners of a triangle run counter-clockwise.
fn faces_its_normal(triangle: &[Vertex]) -> bool {
    let [a, b, c] = [0, 1, 2].map(|i| triangle[i].position);
    let [u, v] = [b, c].map(|p| [p[0] - a[0], p[1] - a[1], p[2] - a[2]]);
    let across = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    (0..3)
        .map(|i| across[i] * triangle[0].normal[i])
        .sum::<f32>()
        > 0.0
}

#[test]
fn however_it_is_packed_the_same_is_drawn() {
    let plain = corners(&mesh("chair.glb"));
    assert_eq!(plain.len(), 48 * 3);
    for triangle in plain.chunks(3) {
        let triangle: Vec<Vertex> = triangle.iter().map(|(_, vertex)| *vertex).collect();
        assert!(faces_its_normal(&triangle));
    }

    for name in [
        "chair-embedded.gltf",
        "chair-draco.glb",
        "chair-draco-sequential.glb",
        "chair-meshopt.glb",
        "chair-meshopt-filtered.glb",
        "chair-quantized.glb",
    ] {
        let packed = corners(&mesh(name));

        assert_eq!(packed.len(), plain.len(), "{name}");
        for ((material, expected), (packed_material, found)) in plain.iter().zip(&packed) {
            assert_eq!(packed_material, material, "{name}");
            assert!(
                near(found.position, expected.position, 1e-3),
                "{name}: {found:?}"
            );
            assert!(
                near(found.normal, expected.normal, 2e-2),
                "{name}: {found:?}"
            );
            assert_eq!(found.color, [1.0; 4]);
        }
    }
}

#[test]
fn texture_coordinates_survive_draco() {
    let (plain, packed) = (
        corners(&mesh("chair.glb")),
        corners(&mesh("chair-draco.glb")),
    );

    for ((_, expected), (_, found)) in plain.iter().zip(&packed) {
        assert!(near(found.uvs[0], expected.uvs[0], 1e-3), "{found:?}");
    }
}

#[test]
fn a_mirror_keeps_the_outside_out() {
    let mirrored = changed("chair.glb", "\"scale\":[0.5,", "\"scale\":[-1,");

    for surface in &mirrored.surfaces {
        for triangle in surface.indices.chunks(3) {
            let corners: Vec<Vertex> = triangle
                .iter()
                .map(|corner| surface.vertices[*corner as usize])
                .collect();
            assert!(faces_its_normal(&corners), "{corners:?}");
        }
    }
}

#[test]
fn a_triangle_without_normals_is_flat() {
    let shapes = mesh("shapes.glb");

    assert_eq!(shapes.surfaces.len(), 3, "a line is no surface");
    for surface in &shapes.surfaces {
        for vertex in &surface.vertices {
            assert_eq!(vertex.normal, [0.0, 0.0, 1.0]);
        }
    }
}
