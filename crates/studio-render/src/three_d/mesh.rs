//! The triangles of a glTF Asset, all in its one space.
//!
//! Every node's place is worked into the vertices, so whoever draws them needs
//! nothing of how the Asset was put together.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use gltf::mesh::{Mode, MorphTarget};
use gltf::{Accessor, Node, Primitive, Semantic, Skin};
use studio_core::MediaError;

use super::document::Document;
use super::{MAX_TRIANGLES, MAX_VERTICES, damaged, draco, unsupported};
use crate::set_view::{Matrix, after};

/// The most surfaces that one is made of, wherever they are.
const MAX_SURFACES: u64 = 1_000_000;

/// Everything that is drawn of a mesh.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mesh {
    pub surfaces: Vec<Surface>,
    /// Whether the Asset has an animation. It is drawn as it stands without.
    pub animated: bool,
}

/// Triangles of one material.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Surface {
    pub vertices: Vec<Vertex>,
    /// Three for each triangle, counter-clockwise as seen from its front.
    pub indices: Vec<u32>,
    /// Which of the Asset's materials it has, if not the plain one.
    pub material: Option<usize>,
}

/// One corner. Positions are in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Vertex {
    pub position: [f32; 3],
    /// Of length 1.
    pub normal: [f32; 3],
    /// Along which the first pair of texture coordinates grows, and whether the
    /// second grows to the left of it, 1, or to the right, -1. All 0 if the
    /// Asset doesn't say.
    pub tangent: [f32; 4],
    /// The two sets of texture coordinates.
    pub uvs: [[f32; 2]; 2],
    /// By which the material's colour is multiplied.
    pub color: [f32; 4],
}

impl Mesh {
    pub fn triangles(&self) -> u64 {
        let corners = self.surfaces.iter().map(|surface| surface.indices.len());
        corners.sum::<usize>() as u64 / 3
    }

    /// How many different materials its surfaces have.
    pub fn materials(&self) -> usize {
        let materials = self.surfaces.iter().map(|surface| surface.material);
        materials.collect::<BTreeSet<_>>().len()
    }

    /// The corners with the least and the most x, y and z. `None` if there is
    /// nothing.
    pub fn bounds(&self) -> Option<[[f32; 3]; 2]> {
        let vertices = self.surfaces.iter().flat_map(|surface| &surface.vertices);
        let positions = vertices.map(|vertex| [vertex.position; 2]);
        positions.reduce(|[from, to], [position, _]| {
            [
                [0, 1, 2].map(|i| from[i].min(position[i])),
                [0, 1, 2].map(|i| to[i].max(position[i])),
            ]
        })
    }

    pub(super) fn read(document: &Document<'_>) -> Result<Mesh, MediaError> {
        let places = places(document)?;
        let mut reading = Reading {
            document,
            places: &places,
            points: BTreeMap::new(),
            vertices: 0,
            triangles: 0,
        };
        let mut surfaces = Vec::new();
        let mut parts = 0;
        for node in drawn(document) {
            let Some(mesh) = node.mesh() else {
                continue;
            };
            // Joints alone say where what hangs on them is.
            let joints = node.skin().map(|skin| reading.joints(&skin)).transpose()?;
            for primitive in mesh.primitives() {
                parts += 1;
                within(parts, MAX_SURFACES, "parts")?;
                surfaces.extend(reading.surface(&primitive, &node, joints.as_deref())?);
            }
        }
        if surfaces.is_empty() {
            return Err(unsupported("there is no triangle in it"));
        }
        Ok(Mesh {
            surfaces,
            animated: document.animated,
        })
    }
}

/// Where each node is, by its index.
fn places(document: &Document<'_>) -> Result<Vec<Matrix>, MediaError> {
    let nodes: Vec<Node<'_>> = document.gltf.nodes().collect();
    let mut parents = vec![None; nodes.len()];
    for node in &nodes {
        for child in node.children() {
            if parents[child.index()].replace(node.index()).is_some() {
                let twice = child.index();
                return Err(damaged(format!("node {twice} is inside two others")));
            }
        }
    }
    let own = |node: &Node<'_>| {
        node.transform()
            .matrix()
            .map(|column| column.map(f64::from))
    };
    let mut places = vec![None; nodes.len()];
    let mut next: Vec<usize> = (0..nodes.len()).filter(|i| parents[*i].is_none()).collect();
    while let Some(index) = next.pop() {
        let parent = parents[index].and_then(|parent: usize| places[parent]);
        let place = match parent {
            Some(parent) => after(&parent, &own(&nodes[index])),
            None => own(&nodes[index]),
        };
        places[index] = Some(place);
        next.extend(nodes[index].children().map(|child| child.index()));
    }
    let places: Option<Vec<Matrix>> = places.into_iter().collect();
    places.ok_or_else(|| damaged("its nodes are inside one another in a circle"))
}

/// The nodes that are shown, each once: those of the scene that it opens with,
/// or of its first, or all of them if it has none.
fn drawn<'a>(document: &'a Document<'_>) -> Vec<Node<'a>> {
    let gltf = &document.gltf;
    let scene = gltf.default_scene().or_else(|| gltf.scenes().next());
    let Some(scene) = scene else {
        return gltf.nodes().collect();
    };
    let mut seen = BTreeSet::new();
    let mut drawn = Vec::new();
    let mut next: Vec<Node<'a>> = scene.nodes().collect();
    next.reverse();
    while let Some(node) = next.pop() {
        if seen.insert(node.index()) {
            next.extend(node.children());
            drawn.push(node);
        }
    }
    drawn
}

/// What one or more primitives take their vertices from.
struct Points {
    positions: Vec<[f32; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    tangents: Option<Vec<[f32; 4]>>,
    uvs: [Option<Vec<[f32; 2]>>; 2],
    colors: Option<Vec<[f32; 4]>>,
    hung: Vec<Hung>,
    /// The corners, if they were packed along.
    indices: Option<Vec<u32>>,
}

/// Up to four joints that each vertex hangs on, and how much on each.
struct Hung {
    joints: Vec<[f32; 4]>,
    weights: Vec<[f32; 4]>,
}

/// What [`Points`] were read from: where Draco packed them, or the accessor of
/// each attribute.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Draco(u64),
    Accessors(Vec<(String, usize)>),
}

/// What moves the vertices of a primitive at rest, and how much, for each of its
/// morph targets that does.
type Morphs<'a> = Vec<(f32, MorphTarget<'a>)>;

/// Which accessors [`Morphs`] are in, and the bits of how much each counts.
type Shape = Vec<(u32, [Option<usize>; 3])>;

struct Reading<'a> {
    document: &'a Document<'a>,
    places: &'a [Matrix],
    /// What was read so far: many primitives may share their vertices, and one
    /// mesh may be in many places.
    points: BTreeMap<(Origin, Shape), Rc<Points>>,
    /// How many there are so far in all surfaces.
    vertices: u64,
    triangles: u64,
}

impl Reading<'_> {
    /// Where each joint of `skin` puts what hangs on it.
    fn joints(&self, skin: &Skin<'_>) -> Result<Vec<Matrix>, MediaError> {
        let joints: Vec<usize> = skin.joints().map(|joint| joint.index()).collect();
        let unbound = match skin.inverse_bind_matrices() {
            Some(accessor) => self.document.vectors::<16>(&accessor, 16, 0.0)?,
            None => vec![IDENTITY; joints.len()],
        };
        if unbound.len() < joints.len() {
            return Err(damaged("a skin has fewer matrices than joints"));
        }
        let placed = joints.iter().zip(unbound).map(|(joint, unbound)| {
            let mut columns = [[0.0; 4]; 4];
            for (at, value) in unbound.into_iter().enumerate() {
                columns[at / 4][at % 4] = f64::from(value);
            }
            after(&self.places[*joint], &columns)
        });
        Ok(placed.collect())
    }

    /// `primitive` as `node` places it, or `None` if it is no surface.
    fn surface(
        &mut self,
        primitive: &Primitive<'_>,
        node: &Node<'_>,
        joints: Option<&[Matrix]>,
    ) -> Result<Option<Surface>, MediaError> {
        let mode = primitive.mode();
        if !matches!(
            mode,
            Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
        ) {
            return Ok(None);
        }
        // Draco's decoder keeps to the same limits as it goes.
        let is_packed = draco::packed(primitive).is_some();
        if !is_packed {
            let corners = match (primitive.indices(), primitive.get(&Semantic::Positions)) {
                (Some(indices), _) => indices.count() as u64,
                (None, positions) => positions.map_or(0, |positions| positions.count() as u64),
            };
            self.triangles += match mode {
                Mode::Triangles => corners / 3,
                _ => corners.saturating_sub(2),
            };
            within(self.triangles, MAX_TRIANGLES, "triangles")?;
        }
        let weights = node.weights().or_else(|| node.mesh()?.weights());
        let Some(points) = self.points(primitive, weights.unwrap_or_default())? else {
            return Ok(None);
        };
        let corners = match (&points.indices, primitive.indices()) {
            // Draco packs triangles, whatever they were before.
            (Some(packed), _) => packed.clone(),
            (None, Some(accessor)) => triangles(mode, self.document.indices(&accessor)?),
            (None, None) => triangles(mode, (0..points.positions.len() as u32).collect()),
        };
        if corners.is_empty() {
            return Ok(None);
        }
        let count = points.positions.len();
        if let Some(corner) = corners.iter().find(|corner| **corner as usize >= count) {
            return Err(damaged(format!(
                "a triangle has vertex {corner}, and there are {count}"
            )));
        }
        if is_packed {
            self.triangles += corners.len() as u64 / 3;
            within(self.triangles, MAX_TRIANGLES, "triangles")?;
        }
        // Without normals every triangle is flat, and shares no corner.
        let is_flat = points.normals.is_none();
        let (picked, mut indices) = match is_flat {
            true => {
                let every = (0..corners.len() as u32).collect();
                (corners, every)
            }
            false => used(&corners, count),
        };
        self.vertices += picked.len() as u64;
        let what = match is_flat {
            true => "vertices, three to every triangle without normals",
            false => "vertices",
        };
        within(self.vertices, MAX_VERTICES, what)?;
        let stands = Turn::of(self.places[node.index()]);
        let mut vertices = Vec::with_capacity(picked.len());
        let mut mirrored = 0;
        for index in picked {
            let index = index as usize;
            let hangs = match joints {
                Some(joints) => points.hanging(index, joints)?.map(Turn::of),
                None => None,
            };
            let turn = hangs.as_ref().unwrap_or(&stands);
            mirrored += usize::from(turn.mirrors);
            vertices.push(points.vertex(index, turn)?);
        }
        // A mirror turns every triangle inside out.
        if mirrored > vertices.len() / 2 {
            for triangle in indices.as_chunks_mut::<3>().0 {
                triangle.swap(1, 2);
            }
        }
        if is_flat {
            flatten(&mut vertices, &indices);
        }
        let material = primitive.material().index();
        Ok(Some(Surface {
            vertices,
            indices,
            material,
        }))
    }

    /// What `primitive` takes its vertices from, with each of its morph targets
    /// counting as much as `weights` say, or `None` if that is nowhere.
    fn points(
        &mut self,
        primitive: &Primitive<'_>,
        weights: &[f32],
    ) -> Result<Option<Rc<Points>>, MediaError> {
        let morphs = weights.iter().copied().zip(primitive.morph_targets());
        let morphs: Morphs<'_> = morphs.filter(|(weight, _)| *weight != 0.0).collect();
        let shape = morphs.iter().map(|(weight, target)| {
            let moved = [target.positions(), target.normals(), target.tangents()];
            let accessors = moved.map(|accessor| accessor.map(|accessor| accessor.index()));
            (weight.to_bits(), accessors)
        });
        let shape: Shape = shape.collect();
        let origin = match draco::packed(primitive) {
            Some(view) => Origin::Draco(view),
            None => {
                let accessors = primitive.attributes();
                let named = accessors.map(|(name, accessor)| (name.to_string(), accessor.index()));
                Origin::Accessors(named.collect())
            }
        };
        let origin = (origin, shape);
        if let Some(points) = self.points.get(&origin) {
            return Ok(Some(points.clone()));
        }
        let Some(points) = Points::read(self.document, primitive, &morphs)? else {
            return Ok(None);
        };
        let points = Rc::new(points);
        self.points.insert(origin, points.clone());
        Ok(Some(points))
    }
}

impl Points {
    fn read(
        document: &Document<'_>,
        primitive: &Primitive<'_>,
        morphs: &Morphs<'_>,
    ) -> Result<Option<Points>, MediaError> {
        if let Some(positions) = primitive.get(&Semantic::Positions) {
            within(positions.count() as u64, MAX_VERTICES, "vertices")?;
        }
        let packed = match draco::packed(primitive) {
            Some(_) => Some(draco::unpack(document, primitive)?),
            None => None,
        };
        let packed = packed.as_ref();
        let Some(positions) = attribute(document, primitive, packed, &Semantic::Positions, 3, 0.0)?
        else {
            return Ok(None);
        };
        let count = positions.len();
        let mut hung = Vec::new();
        for set in 0.. {
            let joints = attribute(document, primitive, packed, &Semantic::Joints(set), 4, 0.0)?;
            let weights = attribute(document, primitive, packed, &Semantic::Weights(set), 4, 0.0)?;
            let (Some(joints), Some(weights)) = (joints, weights) else {
                break;
            };
            hung.push(Hung { joints, weights });
        }
        let mut points = Points {
            normals: attribute(document, primitive, packed, &Semantic::Normals, 3, 0.0)?,
            tangents: attribute(document, primitive, packed, &Semantic::Tangents, 4, 0.0)?,
            uvs: [
                attribute(document, primitive, packed, &Semantic::TexCoords(0), 2, 0.0)?,
                attribute(document, primitive, packed, &Semantic::TexCoords(1), 2, 0.0)?,
            ],
            // One without a fourth number is opaque.
            colors: attribute(document, primitive, packed, &Semantic::Colors(0), 3, 1.0)?,
            hung,
            indices: packed.map(draco::Unpacked::indices),
            positions,
        };
        let lengths = [
            points.normals.as_ref().map(Vec::len),
            points.tangents.as_ref().map(Vec::len),
            points.uvs[0].as_ref().map(Vec::len),
            points.uvs[1].as_ref().map(Vec::len),
            points.colors.as_ref().map(Vec::len),
        ];
        let hung = points
            .hung
            .iter()
            .flat_map(|hung| [hung.joints.len(), hung.weights.len()]);
        if let Some(other) = (lengths.into_iter().flatten().chain(hung)).find(|n| *n != count) {
            return Err(damaged(format!(
                "a part of it has {count} vertices, and something else for {other}"
            )));
        }
        for (weight, target) in morphs {
            let (at, normals, tangents) = (
                Some(&mut points.positions),
                points.normals.as_mut(),
                points.tangents.as_mut(),
            );
            move_by(document, *weight, target.positions(), at)?;
            move_by(document, *weight, target.normals(), normals)?;
            move_by(document, *weight, target.tangents(), tangents)?;
        }
        Ok(Some(points))
    }

    /// Where the joints that `index` hangs on put it, or `None` if it hangs on
    /// none.
    fn hanging(&self, index: usize, joints: &[Matrix]) -> Result<Option<Matrix>, MediaError> {
        let mut sum = [[0.0; 4]; 4];
        let mut total = 0.0;
        for hung in &self.hung {
            for (joint, weight) in hung.joints[index].into_iter().zip(hung.weights[index]) {
                if weight <= 0.0 {
                    continue;
                }
                let matrix = joints
                    .get(joint as usize)
                    .ok_or_else(|| damaged(format!("there is no joint {joint}")))?;
                let weight = f64::from(weight);
                total += weight;
                for (sum, column) in sum.iter_mut().zip(matrix) {
                    for (sum, value) in sum.iter_mut().zip(column) {
                        *sum += weight * value;
                    }
                }
            }
        }
        Ok((total > 0.0).then(|| sum.map(|column| column.map(|value| value / total))))
    }

    fn vertex(&self, index: usize, turn: &Turn) -> Result<Vertex, MediaError> {
        let place = &turn.place;
        let position = self.positions[index].map(f64::from);
        let position = [0, 1, 2].map(|row| {
            let turned: f64 = (0..3).map(|i| place[i][row] * position[i]).sum();
            (turned + place[3][row]) as f32
        });
        if !position.iter().all(|x| x.abs() <= super::REACH) {
            return Err(damaged(format!(
                "vertex {index} is nowhere, or more than 1000 km away"
            )));
        }
        let normal = self.normals.as_ref().map_or([0.0, 0.0, 0.0], |n| n[index]);
        let tangent = self.tangents.as_ref().map(|tangents| {
            let [x, y, z, side] = tangents[index];
            let along = [x, y, z].map(f64::from);
            let along = [0, 1, 2].map(|row| (0..3).map(|i| place[i][row] * along[i]).sum());
            let [x, y, z] = unit(along);
            [x, y, z, if turn.mirrors { -side } else { side }]
        });
        let uv = |set: &Option<Vec<[f32; 2]>>| set.as_ref().map_or([0.0; 2], |uvs| uvs[index]);
        Ok(Vertex {
            position,
            normal: turn.normal(normal),
            tangent: tangent.unwrap_or_default(),
            uvs: [uv(&self.uvs[0]), uv(&self.uvs[1])],
            color: self
                .colors
                .as_ref()
                .map_or([1.0; 4], |colors| colors[index]),
        })
    }
}

/// The attribute `name` of `primitive`, each of its elements of from `least`
/// numbers on and the rest `fill`. From what Draco `packed`, if it did.
fn attribute<const N: usize>(
    document: &Document<'_>,
    primitive: &Primitive<'_>,
    packed: Option<&draco::Unpacked>,
    name: &Semantic,
    least: usize,
    fill: f32,
) -> Result<Option<Vec<[f32; N]>>, MediaError> {
    let Some(accessor) = primitive.get(name) else {
        return Ok(None);
    };
    if let Some(packed) = packed {
        let unpacked = packed.vectors(document, &name.to_string(), &accessor, least, fill)?;
        if unpacked.is_some() {
            return Ok(unpacked);
        }
    }
    document.vectors(&accessor, least, fill).map(Some)
}

/// Moves each of `vectors` `weight` times as far as `by` says for it.
fn move_by<const N: usize>(
    document: &Document<'_>,
    weight: f32,
    by: Option<Accessor<'_>>,
    vectors: Option<&mut Vec<[f32; N]>>,
) -> Result<(), MediaError> {
    let (Some(by), Some(vectors)) = (by, vectors) else {
        return Ok(());
    };
    let moves = document.vectors::<3>(&by, 3, 0.0)?;
    if moves.len() != vectors.len() {
        return Err(damaged(format!(
            "a part of it has {} vertices, and a shape of it {}",
            vectors.len(),
            moves.len()
        )));
    }
    for (vector, by) in vectors.iter_mut().zip(moves) {
        for (number, by) in vector.iter_mut().zip(by) {
            *number += weight * by;
        }
    }
    Ok(())
}

/// The corners of the triangles that `corners` make in `mode`, three to each.
fn triangles(mode: Mode, mut corners: Vec<u32>) -> Vec<u32> {
    match mode {
        Mode::TriangleStrip => {
            let strips = corners.windows(3).enumerate();
            // Every second one runs the other way round.
            let turned = strips.flat_map(|(at, strip)| match at % 2 {
                0 => [strip[0], strip[1], strip[2]],
                _ => [strip[1], strip[0], strip[2]],
            });
            turned.collect()
        }
        Mode::TriangleFan => {
            let Some((first, rest)) = corners.split_first() else {
                return Vec::new();
            };
            rest.windows(2)
                .flat_map(|edge| [*first, edge[0], edge[1]])
                .collect()
        }
        _ => {
            corners.truncate(corners.len() / 3 * 3);
            corners
        }
    }
}

/// Which of `count` vertices are `corners`, and the corners among only those.
fn used(corners: &[u32], count: usize) -> (Vec<u32>, Vec<u32>) {
    const UNUSED: u32 = u32::MAX;
    let mut used = Vec::new();
    // Many small parts may share their vertices with one another.
    if corners.len() < count / 8 {
        let mut places = HashMap::new();
        let corners = corners.iter().map(|corner| {
            *places.entry(*corner).or_insert_with(|| {
                used.push(*corner);
                used.len() as u32 - 1
            })
        });
        let corners = corners.collect();
        return (used, corners);
    }
    let mut places = vec![UNUSED; count];
    let corners = corners.iter().map(|corner| {
        let place = &mut places[*corner as usize];
        if *place == UNUSED {
            *place = used.len() as u32;
            used.push(*corner);
        }
        *place
    });
    let corners = corners.collect();
    (used, corners)
}

fn within(count: u64, most: u64, what: &str) -> Result<(), MediaError> {
    match count <= most {
        true => Ok(()),
        false => Err(unsupported(format!(
            "it has more than {} million {what}, which is the most that is drawn",
            most / 1_000_000
        ))),
    }
}

const IDENTITY: [f32; 16] = {
    let mut matrix = [0.0; 16];
    matrix[0] = 1.0;
    matrix[5] = 1.0;
    matrix[10] = 1.0;
    matrix[15] = 1.0;
    matrix
};

/// A place, and what it does to directions.
struct Turn {
    place: Matrix,
    /// The inverse of its turn and scale, transposed, up to a factor: what is
    /// upright to a surface stays upright to it.
    upright: [[f64; 3]; 3],
    mirrors: bool,
}

impl Turn {
    fn of(place: Matrix) -> Turn {
        let [x, y, z] = [0, 1, 2].map(|i| [place[i][0], place[i][1], place[i][2]]);
        let across = cross(y, z);
        let mirrors = (0..3).map(|i| x[i] * across[i]).sum::<f64>() < 0.0;
        let sign = if mirrors { -1.0 } else { 1.0 };
        let upright = [across, cross(z, x), cross(x, y)].map(|column| column.map(|v| sign * v));
        Turn {
            place,
            upright,
            mirrors,
        }
    }

    fn normal(&self, normal: [f32; 3]) -> [f32; 3] {
        let normal = normal.map(f64::from);
        unit([0, 1, 2].map(|row| (0..3).map(|i| self.upright[i][row] * normal[i]).sum()))
    }
}

/// Gives every triangle the one normal it has by itself. No two share a corner.
fn flatten(vertices: &mut [Vertex], indices: &[u32]) {
    for triangle in indices.as_chunks::<3>().0 {
        let corners = triangle.map(|corner| corner as usize);
        let [a, b, c] = corners.map(|corner| vertices[corner].position.map(f64::from));
        let normal = unit(cross(minus(b, a), minus(c, a)));
        for corner in corners {
            vertices[corner].normal = normal;
        }
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn minus(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] - b[i])
}

/// `vector` at length 1, or up if it has none.
fn unit(vector: [f64; 3]) -> [f32; 3] {
    let length = vector.iter().map(|x| x * x).sum::<f64>().sqrt();
    match length.is_normal() {
        true => vector.map(|x| (x / length) as f32),
        false => [0.0, 1.0, 0.0],
    }
}
