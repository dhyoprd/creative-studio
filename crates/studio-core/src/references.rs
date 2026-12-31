//! What the references of a Character show: whether each has the one face that
//! a Model can recognise somebody by, whether they are all of the same person,
//! and which to send first, cut to what.
//!
//! What is remembered of them is measurements, none of which says who anybody
//! is. What they come to is worked out from those each time, so that a Model's
//! idea of "the same person" can change without looking again.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalysisSubject, Experts, Findings, Inquiry, Lab, ReferenceFindings};
use crate::blobs::BlobHash;
use crate::character::{CharacterId, CharacterReference, Crop};
use crate::error::Error;
use crate::exec::{ExecError, MediaRef};
use crate::faces::{Face, FaceEmbedding, SamePerson, Similarity};
use crate::media::{Frame, MediaSpec};
use crate::model::Project;
use crate::providers::Capability;

/// Something to know of a reference before it is sent anywhere. None of it is
/// wrong: a robot has no face.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "note", rename_all = "snake_case")]
pub enum ReferenceNote {
    /// No face was found in it.
    NoFace,
    /// It shows this many, so nobody can tell from it who is meant.
    SeveralFaces { faces: u32 },
    /// It shows one face, which most of the other references that show one
    /// don't: it may be somebody else's.
    UnlikeTheOthers,
}

/// The most faces of one reference that are compared with the others': the
/// largest.
const MOST_FACES: usize = 8;
/// A face as wide as this many pixels has all the detail that anybody makes
/// use of.
const LARGE: f32 = 256.0;
/// How many of its own sizes a crop around a face is wide and high, so that it
/// has the hair and some shoulder.
const ROOM: f32 = 2.2;
/// How far a crop's middle is below its face's, in sizes of the face.
const LOWER: f32 = 0.15;
/// The side of the picture of a face that its sharpness is measured on, at
/// most.
const SHARPNESS_SIDE: usize = 128;

/// The references of a Character, as they are when they are asked about.
pub(crate) struct References {
    character: CharacterId,
    shown: Vec<Shown>,
}

/// One reference, and the whole image it is of.
pub(crate) struct Shown {
    reference: CharacterReference,
    image: MediaRef,
}

/// The references of `character` in `project`.
pub(crate) fn shown(project: &Project, character: CharacterId) -> Result<Vec<Shown>, Error> {
    let mut characters = project.characters.iter();
    let found = characters.find(|other| other.id == character);
    let found = found.ok_or(Error::CharacterNotFound { character })?;
    let shown = found.references.iter().map(|&reference| {
        let asset = reference.asset;
        let mut assets = project.assets.iter();
        let image = assets.find(|other| other.id == asset);
        let image = image.ok_or(Error::AssetNotFound { asset })?;
        Ok(Shown {
            reference,
            image: MediaRef {
                blob: image.blob,
                spec: image.spec.clone(),
            },
        })
    });
    shown.collect()
}

impl Shown {
    /// The image and the part of it that counts: all that what a Model says of
    /// the reference depends on.
    pub(crate) fn key(&self) -> (BlobHash, Option<Crop>) {
        (self.image.blob, self.reference.crop)
    }

    /// The faces in it, the largest first.
    pub(crate) fn faces(&self, lab: &Lab<'_>) -> Result<Vec<Face>, ExecError> {
        let faces = lab.faces(&self.image)?;
        let faces = faces.frames().first().map(|frame| &frame.faces[..]);
        let mut faces = self.visible(faces.unwrap_or_default());
        faces.sort_by(|a, b| self.size(b).total_cmp(&self.size(a)));
        Ok(faces)
    }

    /// Whose `face`, one of those in it, is.
    pub(crate) fn embedding(&self, lab: &Lab<'_>, face: &Face) -> Result<FaceEmbedding, ExecError> {
        lab.embedding(&self.image, &face.landmarks)
    }

    /// The whole image's width and height, in pixels.
    fn pixels(&self) -> (f32, f32) {
        match &self.image.spec {
            MediaSpec::Image(image) => (image.width as f32, image.height as f32),
            // A reference is always an image.
            _ => (1.0, 1.0),
        }
    }

    /// The box around `face`, in pixels.
    fn bounds(&self, face: &Face) -> Bounds {
        let (width, height) = self.pixels();
        Bounds {
            left: face.top_left.x.share() * width,
            top: face.top_left.y.share() * height,
            right: face.bottom_right.x.share() * width,
            bottom: face.bottom_right.y.share() * height,
        }
    }

    /// The shorter side of the box around `face`, in pixels.
    fn size(&self, face: &Face) -> f32 {
        let bounds = self.bounds(face);
        (bounds.right - bounds.left).min(bounds.bottom - bounds.top)
    }

    /// The part of the image that counts, in pixels.
    fn part(&self) -> Bounds {
        let (width, height) = self.pixels();
        let whole = Bounds {
            left: 0.0,
            top: 0.0,
            right: width,
            bottom: height,
        };
        self.reference.crop.map_or(whole, |crop| Bounds {
            left: crop.x as f32,
            top: crop.y as f32,
            right: (crop.x + crop.width) as f32,
            bottom: (crop.y + crop.height) as f32,
        })
    }

    /// Those of the `faces` in the image whose middles are in the part of it
    /// that counts.
    fn visible(&self, faces: &[Face]) -> Vec<Face> {
        let part = self.part();
        let is_visible = |face: &&Face| {
            let (x, y) = self.bounds(face).middle();
            (part.left..part.right).contains(&x) && (part.top..part.bottom).contains(&y)
        };
        faces.iter().filter(is_visible).copied().collect()
    }
}

/// A rectangle, in pixels of an image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Bounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Bounds {
    fn middle(&self) -> (f32, f32) {
        (
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    /// The part of it that is in `other` too.
    fn within(self, other: Bounds) -> Bounds {
        Bounds {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

/// What was measured of the references, as it is remembered.
#[derive(Debug, Serialize, Deserialize)]
struct Measured {
    references: Vec<Vec<Portrait>>,
    /// How alike each of their faces are, by their places among all faces of
    /// all references. Empty if there is nothing to compare.
    alike: Vec<Vec<Similarity>>,
}

/// What was measured of one face.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Portrait {
    bounds: Bounds,
    /// How much detail it has room for, how squarely it looks into the camera
    /// and how sharp it is: each from 0 to 1.
    size: f32,
    front: f32,
    sharp: f32,
}

impl Portrait {
    /// How good a reference it makes by itself.
    fn quality(&self) -> f32 {
        self.size * self.front * self.sharp
    }
}

impl References {
    pub(crate) fn of(project: &Project, character: CharacterId) -> Result<References, Error> {
        Ok(References {
            character,
            shown: shown(project, character)?,
        })
    }

    /// Whether there is anything to compare one with.
    fn are_compared(&self) -> bool {
        self.shown.len() > 1
    }
}

impl Inquiry for References {
    fn subject(&self) -> AnalysisSubject {
        let character = self.character;
        AnalysisSubject::References { character }
    }

    fn capabilities(&self) -> &'static [Capability] {
        match self.are_compared() {
            true => &[Capability::FaceDetection, Capability::FaceEmbedding],
            false => &[Capability::FaceDetection],
        }
    }

    fn about(&self) -> String {
        let shown: Vec<_> = self.shown.iter().map(Shown::key).collect();
        json(&("references", 2, shown))
    }

    fn answer(&self, lab: &Lab<'_>) -> Result<String, ExecError> {
        // As many again, as most show one face.
        lab.expect_steps(self.shown.len() * if self.are_compared() { 2 } else { 1 });
        let mut faces = Vec::new();
        for shown in &self.shown {
            let mut found = shown.faces(lab)?;
            found.truncate(MOST_FACES);
            faces.push(found);
        }
        let mut references = Vec::new();
        for (shown, faces) in self.shown.iter().zip(&faces) {
            references.push(portraits(lab, shown, faces)?);
        }
        let mut embeddings = Vec::new();
        if self.are_compared() {
            lab.expect_steps(faces.iter().map(Vec::len).sum());
            for (shown, faces) in self.shown.iter().zip(&faces) {
                for face in faces {
                    embeddings.push(shown.embedding(lab, face)?);
                }
            }
        }
        let alike = |a: &FaceEmbedding| embeddings.iter().map(|b| a.similarity(b)).collect();
        Ok(json(&Measured {
            references,
            alike: embeddings.iter().map(alike).collect(),
        }))
    }

    fn findings(&self, answer: &str, experts: &Experts) -> Option<Findings> {
        let measured: Measured = serde_json::from_str(answer).ok()?;
        if measured.references.len() != self.shown.len() {
            return None;
        }
        let expert = experts.get(&Capability::FaceEmbedding);
        let same = expert.and_then(|expert| expert.same_person);
        let judged = measured.judged(same);
        let references = self.shown.iter().zip(&judged);
        let references = references.map(|(shown, judged)| ReferenceFindings {
            reference: shown.reference,
            note: judged.note.clone(),
        });
        let mut order: Vec<usize> = (0..judged.len()).collect();
        // Those that are as good as each other stay as they are.
        order.sort_by(|&a, &b| judged[a].cmp_as_reference(&judged[b]));
        let suggested = order.into_iter().map(|at| {
            let shown = &self.shown[at];
            let faces = &measured.references[at];
            let crop = judged[at].face.map(|face| around(shown, faces, face));
            CharacterReference {
                crop: crop.or(shown.reference.crop),
                ..shown.reference
            }
        });
        Some(Findings::References {
            character: self.character,
            references: references.collect(),
            suggested: suggested.collect(),
        })
    }
}

/// What the measurements of a reference come to.
#[derive(Debug, Clone, PartialEq)]
struct Judged {
    note: Option<ReferenceNote>,
    /// Which of its faces is the Character's, as far as anybody can tell.
    face: Option<usize>,
    quality: f32,
}

impl Judged {
    /// Its quality in twentieths. Nobody sees less of a difference, which is
    /// no reason to change an order that somebody chose.
    fn grade(&self) -> u8 {
        (self.quality * 20.0).round() as u8
    }

    /// The one to send first is less.
    fn cmp_as_reference(&self, other: &Judged) -> Ordering {
        let class = |judged: &Judged| match judged.note {
            None => 0,
            Some(ReferenceNote::SeveralFaces { .. }) => 1,
            Some(ReferenceNote::UnlikeTheOthers) => 2,
            Some(ReferenceNote::NoFace) => 3,
        };
        let by_class = class(self).cmp(&class(other));
        by_class.then_with(|| other.grade().cmp(&self.grade()))
    }
}

impl Measured {
    /// What each reference comes to, with `same` as the similarity of one
    /// person's faces.
    fn judged(&self, same: Option<SamePerson>) -> Vec<Judged> {
        let mut first = 0;
        let mut firsts = Vec::new();
        for faces in &self.references {
            firsts.push(first);
            first += faces.len();
        }
        // The places of those that are alone in their reference, and so
        // certainly the Character's.
        let alone: Vec<usize> = (self.references.iter().zip(&firsts))
            .filter(|(faces, _)| faces.len() == 1)
            .map(|(_, &first)| first)
            .collect();
        let alike = |a: usize, b: usize| self.alike.get(a).and_then(|alike| alike.get(b));
        let is_alike = |a: usize, b: usize| {
            same.is_none_or(|same| alike(a, b).is_none_or(|&alike| alike >= same.likely))
        };
        // To how many of the others that are alone the face at `at` is alike,
        // and how many there are.
        let matches = |at: usize| {
            let others: Vec<usize> = (alone.iter().copied())
                .filter(|&other| other != at)
                .collect();
            let matching = others.iter().filter(|&&other| is_alike(at, other));
            (matching.count(), others.len())
        };
        let judge = |(faces, &first): (&Vec<Portrait>, &usize)| match &faces[..] {
            [] => Judged {
                note: Some(ReferenceNote::NoFace),
                face: None,
                quality: 0.0,
            },
            [face] => {
                let (matching, others) = matches(first);
                let is_unlike = 2 * matching < others;
                Judged {
                    note: is_unlike.then_some(ReferenceNote::UnlikeTheOthers),
                    face: Some(0),
                    quality: face.quality(),
                }
            }
            several => {
                // The largest of those most alike to the others.
                let best = (0..several.len()).rev();
                let best = best.max_by_key(|at| matches(first + at).0);
                Judged {
                    note: Some(ReferenceNote::SeveralFaces {
                        faces: u32::try_from(several.len()).unwrap_or(u32::MAX),
                    }),
                    face: best,
                    quality: best.map_or(0.0, |at| several[at].quality()),
                }
            }
        };
        self.references.iter().zip(&firsts).map(judge).collect()
    }
}

/// The part of `shown` around the face at `at` among its `faces`, with no more
/// of the others than can be helped.
fn around(shown: &Shown, faces: &[Portrait], at: usize) -> Crop {
    let face = faces[at].bounds;
    let (width, height) = (face.right - face.left, face.bottom - face.top);
    let (x, y) = face.middle();
    let (reach, y) = (width.max(height) * ROOM / 2.0, y + height * LOWER);
    let mut crop = Bounds {
        left: x - reach,
        top: y - reach,
        right: x + reach,
        bottom: y + reach,
    }
    .within(shown.part());
    for (_, other) in faces.iter().enumerate().filter(|(other, _)| *other != at) {
        // Cut off on the side where the most room is between them.
        let other = other_side(&face, &other.bounds);
        match other {
            Side::Right(from) => crop.right = crop.right.min(from),
            Side::Left(to) => crop.left = crop.left.max(to),
            Side::Below(from) => crop.bottom = crop.bottom.min(from),
            Side::Above(to) => crop.top = crop.top.max(to),
            Side::Overlapping => {}
        }
    }
    let (left, top) = (crop.left.floor().max(0.0), crop.top.floor().max(0.0));
    let part = shown.part();
    let (right, bottom) = (
        crop.right.ceil().min(part.right),
        crop.bottom.ceil().min(part.bottom),
    );
    Crop {
        x: left as u32,
        y: top as u32,
        // A face's middle is in the part that counts, so there is some.
        width: ((right - left) as u32).max(1),
        height: ((bottom - top) as u32).max(1),
    }
}

/// Where a face is from another, and where it begins.
enum Side {
    Right(f32),
    Left(f32),
    Below(f32),
    Above(f32),
    Overlapping,
}

fn other_side(face: &Bounds, other: &Bounds) -> Side {
    let sides = [
        (other.left - face.right, Side::Right(other.left)),
        (face.left - other.right, Side::Left(other.right)),
        (other.top - face.bottom, Side::Below(other.top)),
        (face.top - other.bottom, Side::Above(other.bottom)),
    ];
    let apart = sides.into_iter().filter(|(gap, _)| *gap >= 0.0);
    let widest = apart.max_by(|(a, _), (b, _)| a.total_cmp(b));
    widest.map_or(Side::Overlapping, |(_, side)| side)
}

/// What an analysis writes, as it is remembered.
pub(crate) fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("what an analysis writes always serialises")
}

/// Measures each of `faces`, which `shown` shows.
fn portraits(lab: &Lab<'_>, shown: &Shown, faces: &[Face]) -> Result<Vec<Portrait>, ExecError> {
    if faces.is_empty() {
        return Ok(Vec::new());
    }
    let picture = lab.still(&shown.image)?;
    let measure = |face: &Face| {
        let bounds = shown.bounds(face);
        Portrait {
            bounds,
            size: (shown.size(face) / LARGE).clamp(0.0, 1.0),
            front: front(shown, face),
            sharp: sharpness(&picture, &bounds),
        }
    };
    Ok(faces.iter().map(measure).collect())
}

/// How squarely `face` looks into the camera, from 0 to 1: by how near its
/// nose is to the middle between its eyes, along the line through them.
fn front(shown: &Shown, face: &Face) -> f32 {
    let (width, height) = shown.pixels();
    let place =
        |point: crate::positions::Point| (point.x.share() * width, point.y.share() * height);
    let (right, left) = (
        place(face.landmarks.right_eye),
        place(face.landmarks.left_eye),
    );
    let nose = place(face.landmarks.nose);
    let eyes = (left.0 - right.0, left.1 - right.1);
    let apart = eyes.0 * eyes.0 + eyes.1 * eyes.1;
    if apart <= 0.0 {
        // In profile one eye hides the other.
        return 0.0;
    }
    let along = ((nose.0 - right.0) * eyes.0 + (nose.1 - right.1) * eyes.1) / apart;
    (1.0 - (along - 0.5).abs() * 2.0).clamp(0.0, 1.0)
}

/// How sharp the part of an RGB `picture` in `bounds` is, from 0 to 1: how
/// much of its contrast is between neighbours, at a size at which any face
/// can be told. So a large picture that is a little soft counts as sharp.
fn sharpness(picture: &Frame, bounds: &Bounds) -> f32 {
    let clamp = |at: f32, most: u32| (at.max(0.0) as u32).min(most) as usize;
    let (left, right) = (
        clamp(bounds.left, picture.width),
        clamp(bounds.right, picture.width),
    );
    let (top, bottom) = (
        clamp(bounds.top, picture.height),
        clamp(bounds.bottom, picture.height),
    );
    let (width, height) = (right.saturating_sub(left), bottom.saturating_sub(top));
    let side = width.min(height).min(SHARPNESS_SIDE);
    if side < 3 {
        return 0.0;
    }
    // Each cell is the average of what it covers.
    let line = picture.width as usize * 3;
    let cell = |column: usize, row: usize| {
        let (from, to) = (column * width / side, (column + 1) * width / side);
        let rows = top + row * height / side..top + (row + 1) * height / side;
        let pixels =
            rows.flat_map(|y| &picture.data[y * line + (left + from) * 3..][..(to - from) * 3]);
        let (count, sum) = pixels.fold((0_u32, 0_u32), |(count, sum), &value| {
            (count + 1, sum + u32::from(value))
        });
        sum as f32 / count.max(1) as f32
    };
    let cells: Vec<f32> = (0..side * side)
        .map(|at| cell(at % side, at / side))
        .collect();
    let inner = (1..side - 1).flat_map(|row| (1..side - 1).map(move |column| row * side + column));
    let edges = inner.map(|at| {
        let around = cells[at - 1] + cells[at + 1] + cells[at - side] + cells[at + side];
        around - 4.0 * cells[at]
    });
    let edges = variance(edges);
    let contrast = variance(cells.iter().copied());
    if contrast <= f32::EPSILON {
        return 0.0;
    }
    let share = edges / contrast;
    // At a tenth it is half as sharp as can be.
    share / (share + 0.1)
}

fn variance(values: impl Iterator<Item = f32>) -> f32 {
    let (count, sum, squares) = values.fold((0.0, 0.0, 0.0), |(count, sum, squares), value| {
        let value = f64::from(value);
        (count + 1.0, sum + value, squares + value * value)
    });
    if count == 0.0 {
        return 0.0;
    }
    let mean = sum / count;
    (squares / count - mean * mean).max(0.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAME: SamePerson = SamePerson {
        likely: Similarity::from_millionths(363_000).unwrap(),
        sure: Similarity::from_millionths(500_000).unwrap(),
    };

    fn portrait(quality: f32) -> Portrait {
        Portrait {
            bounds: Bounds {
                left: 0.0,
                top: 0.0,
                right: 10.0,
                bottom: 10.0,
            },
            size: quality,
            front: 1.0,
            sharp: 1.0,
        }
    }

    /// References with a face of each of these people, who are nothing like
    /// each other.
    fn of(people: &[&[u8]]) -> Vec<Judged> {
        let all: Vec<u8> = people.concat();
        let alike = |a: &u8, b: &u8| Similarity::new(if a == b { 0.9 } else { 0.1 }).unwrap();
        let measured = Measured {
            references: (people.iter())
                .map(|faces| vec![portrait(0.5); faces.len()])
                .collect(),
            alike: (all.iter())
                .map(|a| all.iter().map(|b| alike(a, b)).collect())
                .collect(),
        };
        measured.judged(Some(SAME))
    }

    fn unlike(people: &[&[u8]]) -> Vec<usize> {
        let judged = of(people);
        let notes = judged.iter().enumerate();
        let unlike = Some(ReferenceNote::UnlikeTheOthers);
        notes
            .filter(|(_, judged)| judged.note == unlike)
            .map(|(at, _)| at)
            .collect()
    }

    #[test]
    fn a_face_is_unlike_the_others_if_most_of_them_are_not_like_it() {
        assert!(unlike(&[&[1]]).is_empty());
        assert!(unlike(&[&[1], &[1]]).is_empty());
        assert_eq!(unlike(&[&[1], &[1], &[2]]), [2]);
        assert_eq!(unlike(&[&[1], &[2], &[1], &[1]]), [1]);
        assert_eq!(unlike(&[&[1], &[2]]), [0, 1], "nobody can say which");
        assert!(unlike(&[&[1], &[1], &[], &[3, 4]]).is_empty());
    }

    #[test]
    fn of_several_faces_the_one_the_others_show_is_the_characters() {
        let judged = of(&[&[1], &[2, 1, 3], &[1]]);
        assert_eq!(judged[1].face, Some(1));
        // Nobody else to go by, so it is the largest.
        assert_eq!(of(&[&[2, 1, 3]])[0].face, Some(0));
    }

    #[test]
    fn a_soft_picture_is_less_sharp_whatever_its_contrast() {
        let picture = |colour: &dyn Fn(u32, u32) -> u8| Frame {
            pts: crate::time::Rational::ZERO,
            width: 64,
            height: 64,
            format: crate::media::PixelFormat::Rgb8,
            color: crate::media::ColorMeta {
                matrix: crate::media::YuvMatrix::Bt709,
                range: crate::media::ColorRange::Full,
            },
            data: (0..64 * 64)
                .flat_map(|at| [colour(at % 64, at / 64); 3])
                .collect(),
        };
        let all = Bounds {
            left: 0.0,
            top: 0.0,
            right: 64.0,
            bottom: 64.0,
        };
        let sharp = |colour: &dyn Fn(u32, u32) -> u8| sharpness(&picture(colour), &all);
        let soft = sharp(&|x, _| (x * 4) as u8);
        let fine = sharp(&|x, y| if (x / 2 + y / 2) % 2 == 0 { 100 } else { 120 });

        assert!(fine > 0.8, "{fine}");
        assert!(soft < 0.2, "{soft}");
        assert_eq!(sharp(&|_, _| 90), 0.0, "there is nothing to see");
    }
}
