//! Splats in a glTF Asset (`KHR_gaussian_splatting`).

use std::collections::BTreeMap;

use gltf::Node;
use gltf::mesh::Mode;
use serde::Deserialize;
use serde_json::Value;
use studio_core::{Correction, MediaError};

use super::harmonics::Turning;
use super::{Gaussian, MAX_DEGREE, Splat, checked_count, color, harmonics, quaternion, turned};
use crate::set_view::Matrix;
use crate::three_d::document::Document;
use crate::three_d::{damaged, unsupported};

/// What begins the name of each attribute that only a splat has. The crate that
/// reads glTF takes none of those.
const OWN: &str = "KHR_gaussian_splatting:";
pub(in crate::three_d) const NAME: &str = "KHR_gaussian_splatting";

/// How unlike its sides a node may be scaled, or how far from right angles they
/// may be, and still only turn and scale.
const EVEN: f64 = 1e-3;

/// What a part of a mesh says of itself as a splat.
pub(in crate::three_d) struct Splatting {
    /// In which accessor each of its own attributes is.
    attributes: BTreeMap<String, usize>,
    way: Way,
}

/// How it is to be drawn.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Way {
    #[serde(default)]
    kernel: String,
    #[serde(default)]
    color_space: String,
    #[serde(default)]
    projection: Option<String>,
}

impl Splatting {
    /// Takes what `primitive` says as a splat out of it, if it does.
    pub(in crate::three_d) fn taken(
        primitive: &mut Value,
    ) -> Result<Option<Splatting>, MediaError> {
        let Some(way) = primitive.pointer(&format!("/extensions/{NAME}")) else {
            return Ok(None);
        };
        let wrong = || damaged("what it says of its splat makes no sense");
        let way = Way::deserialize(way).map_err(|_| wrong())?;
        let mut splatting = Splatting {
            attributes: BTreeMap::new(),
            way,
        };
        let Some(attributes) = primitive
            .get_mut("attributes")
            .and_then(Value::as_object_mut)
        else {
            return Ok(Some(splatting));
        };
        let own: Vec<String> = attributes
            .keys()
            .filter(|name| name.starts_with(OWN))
            .cloned()
            .collect();
        for name in own {
            let accessor = attributes.remove(&name).and_then(|at| at.as_u64());
            let accessor = accessor.and_then(|at| usize::try_from(at).ok());
            let name = name[OWN.len()..].to_owned();
            (splatting.attributes).insert(name, accessor.ok_or_else(wrong)?);
        }
        Ok(Some(splatting))
    }

    /// Refuses what isn't drawn as the Gaussians that we know.
    fn check(&self) -> Result<(), MediaError> {
        let Way {
            kernel,
            color_space,
            projection,
        } = &self.way;
        let what = match () {
            _ if kernel != "ellipse" => format!("kernel {kernel}"),
            _ if !["srgb_rec709_display", "lin_rec709_display"].contains(&&**color_space) => {
                format!("colours in {color_space}")
            }
            _ => match projection.as_deref() {
                None | Some("perspective") => return Ok(()),
                Some(projection) => format!("projection {projection}"),
            },
        };
        Err(unsupported(format!(
            "its splat has the {what}, which isn't read"
        )))
    }

    fn is_linear(&self) -> bool {
        self.way.color_space == "lin_rec709_display"
    }

    /// The highest degree that it has harmonics of.
    fn degree(&self) -> u8 {
        let has = |degree: &u8| self.attributes.contains_key(&harmonic(*degree, 0));
        (1..=MAX_DEGREE).take_while(has).last().unwrap_or(0)
    }

    /// The elements of attribute `name`.
    fn read<const N: usize>(
        &self,
        document: &Document<'_>,
        name: &str,
    ) -> Result<Vec<[f32; N]>, MediaError> {
        let accessor = self.attributes.get(name);
        let accessor = accessor.and_then(|at| document.gltf.accessors().nth(*at));
        let accessor = accessor.ok_or_else(|| damaged(format!("its splat has no {name}")))?;
        document.vectors(&accessor, N, 0.0)
    }
}

fn harmonic(degree: u8, nth: usize) -> String {
    format!("SH_DEGREE_{degree}_COEF_{nth}")
}

/// All the splats that `nodes` show, as one. `places` say where each node is.
pub(in crate::three_d) fn read(
    document: &Document<'_>,
    nodes: &[Node<'_>],
    places: &[Matrix],
) -> Result<Splat, MediaError> {
    let shown = nodes.iter().filter_map(|node| Some((node, node.mesh()?)));
    let parts: Vec<_> = shown
        .flat_map(|(node, mesh)| {
            let place = places[node.index()];
            mesh.primitives()
                .map(move |part| (place, mesh.index(), part))
        })
        .collect();
    let mut splattings = Vec::new();
    let mut count = 0;
    for (place, mesh, part) in &parts {
        let Some(splatting) = document.splattings.get(&(*mesh, part.index())) else {
            return Err(unsupported(
                "it has both splats and meshes, and an Asset is one or the other",
            ));
        };
        splatting.check()?;
        if part.mode() != Mode::Points {
            return Err(damaged("its splat isn't made of points"));
        }
        let positions = part.get(&gltf::Semantic::Positions);
        let positions = positions.ok_or_else(|| damaged("its splat has no POSITION"))?;
        count += positions.count() as u64;
        checked_count(count)?;
        splattings.push((place, splatting, positions));
    }
    let degrees = splattings
        .iter()
        .map(|(_, splatting, _)| splatting.degree());
    let mut splat = Splat::new(degrees.max().unwrap_or(0), Correction::NONE);
    let mut linear = splattings.iter().map(|(_, part, _)| part.is_linear());
    splat.is_linear = linear.next().unwrap_or(false);
    if linear.any(|is_linear| is_linear != splat.is_linear) {
        return Err(unsupported("its splats have colours of different kinds"));
    }
    splat.reserve(count as usize);
    for (place, splatting, positions) in splattings {
        let positions = document.vectors::<3>(&positions, 3, 0.0)?;
        add(
            &mut splat,
            document,
            &Stands::at(place)?,
            splatting,
            positions,
        )?;
    }
    splat.checked()
}

fn add(
    splat: &mut Splat,
    document: &Document<'_>,
    stands: &Stands,
    splatting: &Splatting,
    positions: Vec<[f32; 3]>,
) -> Result<(), MediaError> {
    let count = positions.len();
    let rotations = splatting.read::<4>(document, "ROTATION")?;
    let scales = splatting.read::<3>(document, "SCALE")?;
    let opacities = splatting.read::<1>(document, "OPACITY")?;
    let colors = splatting.read::<3>(document, &harmonic(0, 0))?;
    let degree = splatting.degree();
    let names = (1..=degree)
        .flat_map(|degree| (0..2 * usize::from(degree) + 1).map(move |nth| harmonic(degree, nth)));
    let found = names.map(|name| splatting.read::<3>(document, &name));
    let found = found.collect::<Result<Vec<_>, _>>()?;
    let lengths = [rotations.len(), scales.len(), opacities.len(), colors.len()];
    let mut lengths = lengths.into_iter().chain(found.iter().map(Vec::len));
    if lengths.any(|length| length != count) {
        return Err(damaged(
            "its splat has more of one attribute than of another",
        ));
    }
    let turning = Turning::new(degree, stands.turn);
    let turn = quaternion(stands.turn).map(|part| part as f32);
    let size = stands.size as f32;
    let all = harmonics(splat.degree) * 3;
    for (nth, position) in positions.into_iter().enumerate() {
        let mut harmonics = [0.0; 45];
        for (harmonic, found) in harmonics.as_chunks_mut::<3>().0.iter_mut().zip(&found) {
            *harmonic = found[nth];
        }
        if !stands.is_upright {
            turning.turn(&mut harmonics);
        }
        let gaussian = Gaussian {
            position: stands.place(position),
            scale: scales[nth].map(|side| side * size),
            rotation: turned(turn, rotations[nth]),
            color: colors[nth].map(color),
            opacity: opacities[nth][0],
        };
        splat.push(gaussian, harmonics.into_iter().take(all));
    }
    Ok(())
}

/// Where a splat stands, how large and how turned.
struct Stands {
    place: Matrix,
    size: f64,
    turn: [[f64; 3]; 3],
    /// Whether it isn't turned.
    is_upright: bool,
}

impl Stands {
    fn at(place: &Matrix) -> Result<Stands, MediaError> {
        let [x, y, z, _] = place.map(|[x, y, z, _]| [x, y, z]);
        let dot = |a: [f64; 3], b: [f64; 3]| (0..3).map(|i| a[i] * b[i]).sum::<f64>();
        let sizes = [x, y, z].map(|side| dot(side, side).sqrt());
        let size = sizes.iter().sum::<f64>() / 3.0;
        let turn = [x, y, z].map(|side| side.map(|part| part / size));
        let [x, y, z] = turn;
        let across = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
        let is_even = sizes.iter().all(|side| (side / size - 1.0).abs() < EVEN)
            && [dot(x, y), dot(y, z), dot(z, x)]
                .iter()
                .all(|off| off.abs() < EVEN)
            && dot(across, z) > 0.0;
        if !is_even {
            return Err(unsupported(
                "its splat is stretched, skewed or mirrored by its node, and Gaussians can only \
                 be turned and scaled",
            ));
        }
        Ok(Stands {
            place: *place,
            size,
            turn,
            is_upright: turn == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        })
    }

    fn place(&self, position: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = position.map(f64::from);
        let [right, up, back, at] = self.place;
        [0, 1, 2].map(|i| (right[i] * x + up[i] * y + back[i] * z + at[i]) as f32)
    }
}
