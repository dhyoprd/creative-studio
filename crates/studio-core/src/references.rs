//! What the references of a Character show: whether each has the one face that
//! a Model can recognise somebody by.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalysisSubject, Findings, Inquiry, Lab, ReferenceFindings};
use crate::blobs::BlobHash;
use crate::character::{CharacterId, CharacterReference, Crop};
use crate::error::Error;
use crate::exec::{ExecError, MediaRef};
use crate::faces::Face;
use crate::media::MediaSpec;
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
}

/// The references of a Character, as they are when they are asked about.
pub(crate) struct References {
    character: CharacterId,
    shown: Vec<Shown>,
}

/// One reference, and the whole image it is of.
struct Shown {
    reference: CharacterReference,
    image: MediaRef,
}

impl References {
    pub(crate) fn of(project: &Project, character: CharacterId) -> Result<References, Error> {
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
        Ok(References {
            character,
            shown: shown.collect::<Result<_, Error>>()?,
        })
    }
}

impl Inquiry for References {
    fn subject(&self) -> AnalysisSubject {
        let character = self.character;
        AnalysisSubject::References { character }
    }

    fn capabilities(&self) -> &'static [Capability] {
        &[Capability::FaceDetection]
    }

    fn about(&self) -> String {
        let shown: Vec<(&BlobHash, Option<Crop>)> = self
            .shown
            .iter()
            .map(|shown| (&shown.image.blob, shown.reference.crop))
            .collect();
        json(&("references", 1, shown))
    }

    fn answer(&self, lab: &Lab<'_>) -> Result<String, ExecError> {
        lab.expect_steps(self.shown.len());
        let mut notes = Vec::new();
        for shown in &self.shown {
            let faces = lab.faces(&shown.image)?;
            let faces = faces.frames().first().map(|frame| &frame.faces[..]);
            let faces = visible(faces.unwrap_or_default(), shown);
            notes.push(note(faces.len()));
        }
        Ok(json(&notes))
    }

    fn findings(&self, answer: &str) -> Option<Findings> {
        let notes: Vec<Option<ReferenceNote>> = serde_json::from_str(answer).ok()?;
        let references = self.shown.iter().zip(notes.iter());
        let references = references.map(|(shown, note)| ReferenceFindings {
            reference: shown.reference,
            note: note.clone(),
        });
        (notes.len() == self.shown.len()).then(|| Findings::References {
            character: self.character,
            references: references.collect(),
        })
    }
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("what an analysis writes always serialises")
}

/// What to say of a reference that shows `faces` faces.
fn note(faces: usize) -> Option<ReferenceNote> {
    match u32::try_from(faces).unwrap_or(u32::MAX) {
        0 => Some(ReferenceNote::NoFace),
        1 => None,
        faces => Some(ReferenceNote::SeveralFaces { faces }),
    }
}

/// Those of the `faces` in an image that are in the part of it that the
/// reference `shown` is: their middles are.
fn visible(faces: &[Face], shown: &Shown) -> Vec<Face> {
    let (Some(crop), MediaSpec::Image(image)) = (shown.reference.crop, &shown.image.spec) else {
        return faces.to_vec();
    };
    let middle = |from: f32, to: f32, all: u32| f64::from(from + to) / 2.0 * f64::from(all);
    let is_within = |at: f64, from: u32, len: u32| {
        (f64::from(from)..f64::from(from) + f64::from(len)).contains(&at)
    };
    let is_visible = |face: &&Face| {
        let (from, to) = (face.top_left, face.bottom_right);
        let x = middle(from.x.share(), to.x.share(), image.width);
        let y = middle(from.y.share(), to.y.share(), image.height);
        is_within(x, crop.x, crop.width) && is_within(y, crop.y, crop.height)
    };
    faces.iter().filter(is_visible).copied().collect()
}
