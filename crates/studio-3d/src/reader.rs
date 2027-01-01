//! What 3D media is, for core to import it and to keep what Jobs make.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use studio_core::{
    BoundingBox, MediaError, MediaSpec, MeshSpec, Millionths, SplatSpec, ThreeDReader,
};
use studio_render::ThreeD;

/// The [`ThreeDReader`] over `studio-render`'s decoder.
#[derive(Debug, Default)]
pub struct Reader;

impl ThreeDReader for Reader {
    fn inspect(&self, file: &Path) -> Result<Option<MediaSpec>, MediaError> {
        let spec = match ThreeD::read(file)? {
            Some(ThreeD::Mesh(mesh)) => MediaSpec::Mesh(MeshSpec {
                triangles: mesh.triangles(),
                materials: mesh.materials() as u32,
                bounds: exact(mesh.bounds())?,
                animated: mesh.animated,
            }),
            Some(ThreeD::Splat(splat)) => MediaSpec::Splat(SplatSpec {
                gaussians: splat.gaussians.len() as u64,
                degree: splat.degree,
                bounds: exact(splat.bounds())?,
                upright: splat.upright,
            }),
            None => {
                return match foreign(&head(file)?) {
                    Some(format) => Err(MediaError::Unsupported {
                        reason: format!(
                            "it is {format}, and 3D media is read from .glb, .gltf, .ply and .spz"
                        ),
                    }),
                    None => Ok(None),
                };
            }
        };
        Ok(Some(spec))
    }

    fn packed(&self, file: &Path) -> Result<Option<Vec<u8>>, MediaError> {
        ThreeD::packed(file)
    }
}

/// What is exactly as large as `corners` are apart.
fn exact(corners: Option<[[f32; 3]; 2]>) -> Result<BoundingBox, MediaError> {
    let [from, to] = corners.ok_or_else(|| MediaError::Unsupported {
        reason: "there is nothing in it".to_owned(),
    })?;
    let exact = |corner: [f32; 3]| {
        corner.map(|metres| Millionths::new(metres.into()).unwrap_or(Millionths::MAX))
    };
    Ok(BoundingBox {
        from: exact(from),
        to: exact(to),
    })
}

/// How much of a file says of what other format it is.
const HEAD: u64 = 4096;

fn head(file: &Path) -> Result<Vec<u8>, MediaError> {
    let unreadable = |error: io::Error| MediaError::Unreadable {
        reason: error.to_string(),
    };
    let mut head = Vec::new();
    let file = File::open(file).map_err(unreadable)?;
    file.take(HEAD).read_to_end(&mut head).map_err(unreadable)?;
    Ok(head)
}

/// Which 3D format that isn't read `head` begins like, if any.
fn foreign(head: &[u8]) -> Option<&'static str> {
    let has = |what: &[u8]| head.windows(what.len()).any(|part| part == what);
    if head.starts_with(b"Kaydara FBX Binary") || head.starts_with(b"; FBX") {
        return Some("FBX");
    }
    if head.starts_with(b"#usda") || head.starts_with(b"PXR-USDC") {
        return Some("USD");
    }
    if head.starts_with(b"PK\x03\x04") {
        return match () {
            _ if has(b".usd") => Some("USDZ"),
            _ if has(b"meta.json") || has(b"means_l") => Some("SOG"),
            _ => None,
        };
    }
    if head.starts_with(b"glTF") {
        return None;
    }
    if is_obj(head) {
        return Some("OBJ");
    }
    is_bare_splat(head).then_some(".splat")
}

/// Whether `head` is text whose lines are vertices, as an OBJ's are.
fn is_obj(head: &[u8]) -> bool {
    let Ok(text) = str::from_utf8(head).or_else(|e| str::from_utf8(&head[..e.valid_up_to()]))
    else {
        return false;
    };
    let is_vertex = |line: &str| {
        let mut words = line.split_whitespace();
        let numbers = |words: std::str::SplitWhitespace<'_>| {
            let numbers: Vec<_> = words.map(str::parse::<f32>).collect();
            numbers.len() >= 3 && numbers.iter().all(Result::is_ok)
        };
        words.next() == Some("v") && numbers(words)
    };
    let known = ["mtllib ", "usemtl ", "o ", "g "];
    let mut lines = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty());
    lines
        .next()
        .is_some_and(|line| is_vertex(line) || known.iter().any(|word| line.starts_with(word)))
}

/// Whether `head` holds nothing but Gaussians of 32 bytes, as a `.splat` does,
/// which has no mark of its own: a position and a size as six numbers, a colour
/// and a turn as eight bytes.
fn is_bare_splat(head: &[u8]) -> bool {
    let (gaussians, _) = head.as_chunks::<32>();
    let is_gaussian = |gaussian: &[u8; 32]| {
        let (numbers, _) = gaussian[..24].as_chunks::<4>();
        let is_near = |number: &[u8; 4]| {
            let number = f32::from_le_bytes(*number).abs();
            number == 0.0 || (1e-12..1e5).contains(&number)
        };
        let is_size = |number: &[u8; 4]| f32::from_le_bytes(*number) > 0.0;
        numbers.iter().all(is_near) && numbers[3..].iter().all(is_size)
    };
    gaussians.len() >= 4 && gaussians.iter().all(is_gaussian)
}
