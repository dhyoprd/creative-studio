//! Made-up faces: patches that a test can draw, and that this Provider finds
//! and tells apart as a real Model does a photo's. Whose face one is, and
//! which way it looks, is drawn on it, so what an analysis should say of it
//! follows from the drawing.
//!
//! A face is magenta. The grey mark in it is its nose, off to the side if it
//! is turned, and how light it is says who it is.

use studio_core::{
    Confidence, Face, FaceEmbedding, FaceLandmarks, Faces, FacesInFrame, Frame, FrameRequest,
    JobInput, MediaReader, PixelFormat, Point,
};

/// The bytes of a pixel here.
const PIXEL: usize = 3;
/// The colour of a face, and of every other pixel of a sharp one.
const SKIN: [u8; 3] = [255, 0, 255];
const TEXTURE: [u8; 3] = [205, 0, 205];
/// Anything narrower or lower is no face.
const FEWEST_PIXELS: usize = 8;
/// How sure this Provider is of a face, whatever it looks like.
const SURE: f32 = 0.9;
/// How far from the middle a turned face has its nose, as a share of its
/// width.
const TURNED_BY: f32 = 0.2;

/// Somebody's face, to be drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadeUpFace {
    /// Whose it is, from 0 to 255. The embeddings of two faces are as far
    /// apart as these are: those of 0 and 255 are opposites.
    pub person: u8,
    /// Its top left corner, and how wide and high it is, in pixels.
    pub at: (u32, u32),
    pub side: u32,
    /// Whether it looks to the side.
    pub turned: bool,
    /// Whether it is out of focus.
    pub blurred: bool,
}

impl MadeUpFace {
    /// The face of `person`, `side` pixels wide, at `at`: sharp and looking
    /// into the camera.
    pub fn new(person: u8, at: (u32, u32), side: u32) -> MadeUpFace {
        MadeUpFace {
            person,
            at,
            side,
            turned: false,
            blurred: false,
        }
    }

    /// Draws it on `frame`, which is RGB. What is outside isn't drawn.
    pub fn draw(&self, frame: &mut Frame) {
        assert_eq!(frame.format, PixelFormat::Rgb8, "faces are drawn in RGB");
        let side = self.side as f32;
        let nose = if self.turned { 0.5 + TURNED_BY } else { 0.5 };
        let in_mark = |x: u32, y: u32| {
            let (across, down) = ((x as f32 + 0.5) / side, (y as f32 + 0.5) / side);
            (across - nose).abs() < 0.15 && (down - 0.55).abs() < 0.15
        };
        let pixels = (0..self.side).flat_map(|y| (0..self.side).map(move |x| (x, y)));
        for (x, y) in pixels {
            let colour = match (x + y) % 2 {
                _ if in_mark(x, y) => [self.person; 3],
                1 if !self.blurred => TEXTURE,
                _ => SKIN,
            };
            let (x, y) = (self.at.0 + x, self.at.1 + y);
            if x < frame.width && y < frame.height {
                let at = (y as usize * frame.width as usize + x as usize) * PIXEL;
                frame.data[at..at + PIXEL].copy_from_slice(&colour);
            }
        }
    }
}

/// The faces in each Frame of `input`.
pub(super) fn find(input: &JobInput, reader: &dyn MediaReader) -> Result<Faces, String> {
    let mut found = Vec::new();
    each_frame(input, reader, |frame| {
        found.push(FacesInFrame {
            pts: frame.pts,
            faces: in_frame(frame),
        });
        true
    })?;
    Faces::new(found).ok_or_else(|| "the media has too many Frames".to_owned())
}

/// Who has the face in `input` with these `landmarks`.
pub(super) fn embed(
    input: &JobInput,
    landmarks: &FaceLandmarks,
    reader: &dyn MediaReader,
) -> Result<FaceEmbedding, String> {
    let mut person = None;
    each_frame(input, reader, |frame| {
        let pixel = |share: f32, all: u32| (share * all as f32) as usize;
        let (x, y) = (
            pixel(landmarks.nose.x.share(), frame.width),
            pixel(landmarks.nose.y.share(), frame.height),
        );
        let at = (y * frame.width as usize + x) * PIXEL;
        person = frame.data.get(at).copied();
        false
    })?;
    let person = person.ok_or("the nose is outside the crop")?;
    Ok(embedding_of(person))
}

/// What this Provider makes of the face of `person`.
pub fn embedding_of(person: u8) -> FaceEmbedding {
    let direction = f32::from(person) / 255.0 * std::f32::consts::PI;
    FaceEmbedding::new(&[direction.cos(), direction.sin()]).expect("its length is 1")
}

/// Gives each Frame of `input` to `look`, in RGB, until it has seen enough.
fn each_frame(
    input: &JobInput,
    reader: &dyn MediaReader,
    mut look: impl FnMut(&Frame) -> bool,
) -> Result<(), String> {
    let failed = |error| format!("the input {} can't be decoded: {error}", input.media.blob);
    let request = FrameRequest::new(PixelFormat::Rgb8);
    let mut frames = reader.open(&input.file, request).map_err(failed)?;
    while let Some(frame) = frames.next_frame().map_err(failed)? {
        if !look(&frame) {
            break;
        }
    }
    Ok(())
}

/// The faces in an RGB `frame`, from the top down.
fn in_frame(frame: &Frame) -> Vec<Face> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let pixel = |at: usize| &frame.data[at * PIXEL..at * PIXEL + PIXEL];
    let is_skin = |at: usize| matches!(*pixel(at), [r, g, b] if r > 180 && b > 180 && g < 90);
    let mut seen = vec![false; width * height];
    let mut faces = Vec::new();
    for start in 0..seen.len() {
        if seen[start] || !is_skin(start) {
            continue;
        }
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        let mut next = vec![start];
        seen[start] = true;
        while let Some(at) = next.pop() {
            let (x, y) = (at % width, at / width);
            (left, right) = (left.min(x), right.max(x + 1));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
            let beside = [
                (x > 0).then(|| at - 1),
                (x + 1 < width).then(|| at + 1),
                (y > 0).then(|| at - width),
                (y + 1 < height).then(|| at + width),
            ];
            for at in beside.into_iter().flatten() {
                if !seen[at] && is_skin(at) {
                    seen[at] = true;
                    next.push(at);
                }
            }
        }
        if right - left < FEWEST_PIXELS || bottom - top < FEWEST_PIXELS {
            continue;
        }
        // The mark is the only part of a face that isn't skin.
        let inside = (top..bottom).flat_map(|y| (left..right).map(move |x| (x, y)));
        let mark = inside.filter(|&(x, y)| !is_skin(y * width + x));
        let (count, across, down) = mark.fold((0, 0.0, 0.0), |(count, across, down), (x, y)| {
            (count + 1, across + x as f32 + 0.5, down + y as f32 + 0.5)
        });
        if count == 0 {
            continue;
        }
        let nose = (across / count as f32, down / count as f32);
        let point = |x: f32, y: f32| {
            Point::new(x / width as f32, y / height as f32).expect("no Frame is empty")
        };
        let (from, size) = ((left, top), (right - left, bottom - top));
        let part = |x: f32, y: f32| {
            point(
                from.0 as f32 + x * size.0 as f32,
                from.1 as f32 + y * size.1 as f32,
            )
        };
        faces.push(Face {
            top_left: part(0.0, 0.0),
            bottom_right: part(1.0, 1.0),
            landmarks: FaceLandmarks {
                right_eye: part(0.3, 0.35),
                left_eye: part(0.7, 0.35),
                nose: point(nose.0, nose.1),
                right_mouth: part(0.35, 0.8),
                left_mouth: part(0.65, 0.8),
            },
            confidence: Confidence::new(SURE).expect("a number"),
        });
        if faces.len() == Faces::MOST_IN_FRAME {
            break;
        }
    }
    faces
}
