//! Runs YuNet on a photo of one face, for the ONNX Runtime test and the
//! `yunet` example. Just enough of its decoding to compare one face: no
//! threshold and no overlap removal.

use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::session::builder::SessionBuilder;
use ort::value::Tensor;

/// The strides of YuNet's three grids of anchors.
const STRIDES: [usize; 3] = [8, 16, 32];

/// The photo, in pixels. Both sizes are multiples of the largest stride.
const WIDTH: usize = 256;
const HEIGHT: usize = 288;

/// The folder of the ONNX Runtime that `third_party/onnxruntime/fetch.sh` downloads.
pub fn library_dir() -> PathBuf {
    std::env::var_os("ONNXRUNTIME_LIB_DIR")
        .expect(".cargo/config.toml sets ONNXRUNTIME_LIB_DIR")
        .into()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The face YuNet is surest of, in pixels.
#[derive(Debug)]
pub struct Face {
    pub score: f32,
    /// Left, top, width, height.
    pub bounds: [f32; 4],
    /// x and y of the right eye, left eye, nose tip, and the right and left
    /// corners of the mouth.
    pub landmarks: [f32; 10],
}

/// Opens YuNet with the photo's size fixed, as CoreML needs.
pub fn open(builder: SessionBuilder) -> ort::Result<Session> {
    let model = std::fs::read(fixture("yunet/face_detection_yunet_2026may.onnx")).unwrap();
    builder
        .with_dimension_override("height", HEIGHT as i64)?
        .with_dimension_override("width", WIDTH as i64)?
        .commit_from_memory(&model)
}

/// The surest face in `tests/fixtures/rembrandt.png`.
pub fn detect(session: &mut Session) -> ort::Result<Face> {
    let photo = image::open(fixture("rembrandt.png")).unwrap().to_rgb8();
    assert_eq!(photo.dimensions(), (WIDTH as u32, HEIGHT as u32));
    // YuNet takes planes of blue, green and red, 0 to 255.
    let input: Vec<f32> = [2, 1, 0]
        .into_iter()
        .flat_map(|channel| photo.pixels().map(move |pixel| f32::from(pixel[channel])))
        .collect();
    let outputs = session.run(ort::inputs![
        "input" => Tensor::from_array(([1, 3, HEIGHT, WIDTH], input))?
    ])?;

    let mut best: Option<Face> = None;
    for stride in STRIDES {
        let output = |name: &str| -> ort::Result<&[f32]> {
            Ok(outputs[format!("{name}_{stride}")]
                .try_extract_tensor::<f32>()?
                .1)
        };
        let (class, object) = (output("cls")?, output("obj")?);
        let (boxes, points) = (output("bbox")?, output("kps")?);
        for anchor in 0..class.len() {
            let score = (class[anchor].clamp(0.0, 1.0) * object[anchor].clamp(0.0, 1.0)).sqrt();
            if best.as_ref().is_some_and(|face| face.score >= score) {
                continue;
            }
            let size = stride as f32;
            let column = (anchor % (WIDTH / stride)) as f32;
            let row = (anchor / (WIDTH / stride)) as f32;
            let bounds = &boxes[anchor * 4..][..4];
            let (width, height) = (bounds[2].exp() * size, bounds[3].exp() * size);
            let points = &points[anchor * 10..][..10];
            best = Some(Face {
                score,
                bounds: [
                    (column + bounds[0]) * size - width / 2.0,
                    (row + bounds[1]) * size - height / 2.0,
                    width,
                    height,
                ],
                landmarks: std::array::from_fn(|i| {
                    let cell = if i % 2 == 0 { column } else { row };
                    (cell + points[i]) * size
                }),
            });
        }
    }
    Ok(best.expect("YuNet has anchors"))
}
