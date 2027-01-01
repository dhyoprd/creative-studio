//! Drift: how much the faces in some media are still those of the Characters
//! it should show, and when they were least.
//!
//! What is remembered is how alike the faces are, Frame by Frame. The verdict
//! is worked out from that each time, by what the Model's Endpoint says of one
//! person's faces, so that can change without looking again.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::analysis::{AnalysisSubject, Experts, Findings, Inquiry, Lab};
use crate::asset::AssetId;
use crate::blobs::BlobHash;
use crate::bounds::Bounds;
use crate::character::{CharacterId, Crop};
use crate::error::Error;
use crate::exec::{ExecError, MediaRef};
use crate::faces::{Face, FaceEmbedding, SamePerson, Similarity};
use crate::matching::best_match;
use crate::model::Project;
use crate::playback::PlaybackSource;
use crate::providers::Capability;
use crate::references::{Shown, json, shown};
use crate::samples;
use crate::storyboard::ShotId;
use crate::take::TakeId;
use crate::time::Rational;
use crate::timeline::ClipSource;

/// The most faces of one Frame that are compared: the largest.
const MOST_FACES: usize = 16;

/// What is looked at for drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriftSource {
    /// What a Take shows: the media of its first Output Node that has a
    /// picture.
    Take { shot: ShotId, take: TakeId },
    /// An image or a video.
    Asset { asset: AssetId },
}

impl From<DriftSource> for PlaybackSource {
    fn from(source: DriftSource) -> PlaybackSource {
        match source {
            DriftSource::Take { shot, take } => PlaybackSource::Shot {
                shot,
                take: Some(take),
            },
            DriftSource::Asset { asset } => PlaybackSource::Asset { asset },
        }
    }
}

/// How well some media kept one Character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterDrift {
    pub character: CharacterId,
    #[serde(flatten)]
    pub drift: Drift,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Drift {
    Scored {
        verdict: DriftVerdict,
        /// How many Frames were looked at.
        frames: u32,
        /// How many of them show the Character, as far as anybody can tell.
        seen_in: u32,
        /// How alike the face there is to the Character's. `None` if no Frame
        /// shows them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        likeness: Option<Likeness>,
    },
    /// There is nothing to go by.
    NotScorable { why: NotScorable },
}

/// How alike a Character's face is to that in its references, over the Frames
/// that show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Likeness {
    /// The typical one: half of the Frames are more alike and half less.
    pub median: Similarity,
    pub lowest: Similarity,
    /// When the first Frame with the lowest starts showing, in seconds.
    pub lowest_at: Rational,
}

/// What the typical likeness comes to. It decides nothing by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DriftVerdict {
    /// It is certainly their face.
    Holds,
    /// It may well be theirs, and somebody should look.
    Unsure,
    /// It is more likely somebody else's.
    Drifted,
    /// No Frame shows a face that could be theirs.
    NotSeen,
}

/// Why a Character can't be scored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotScorable {
    /// None of its references shows one face.
    NoFaceInReferences,
    /// The media has no picture.
    NoPicture,
}

/// Some media, and the Characters it should show, as they are when asked
/// about.
pub(crate) struct DriftOf {
    source: DriftSource,
    /// `None` if it has no picture.
    media: Option<MediaRef>,
    characters: Vec<(CharacterId, Vec<Shown>)>,
}

/// When a Character was seen, and how alike the face was to theirs.
type Seen = Vec<(Rational, Similarity)>;

/// What was measured, as it is remembered.
#[derive(Debug, Serialize, Deserialize)]
struct Measured {
    /// How many Frames were looked at.
    frames: u32,
    /// How alike each Character is to the face it got, for each Frame it got
    /// one in. `None` for one whose references show no face.
    characters: Vec<Option<Seen>>,
}

impl DriftOf {
    pub(crate) fn new(
        project: &Project,
        source: DriftSource,
        characters: &[CharacterId],
    ) -> Result<DriftOf, Error> {
        let mut seen = BTreeSet::new();
        if characters.is_empty() || !characters.iter().all(|id| seen.insert(*id)) {
            return Err(Error::InvalidArgument {
                reason: "drift is scored against one or more different Characters".to_owned(),
            });
        }
        let characters = characters.iter().map(|&id| Ok((id, shown(project, id)?)));
        Ok(DriftOf {
            source,
            media: picture(project, source)?,
            characters: characters.collect::<Result<_, Error>>()?,
        })
    }
}

/// What `source` shows, or `None` if it is only audio.
fn picture(project: &Project, source: DriftSource) -> Result<Option<MediaRef>, Error> {
    let (clip, missing) = match source {
        DriftSource::Asset { asset } => {
            (ClipSource::Asset { asset }, Error::AssetNotFound { asset })
        }
        DriftSource::Take { shot, take } => {
            let found = project.storyboard.shot(shot);
            found.ok_or(Error::ShotNotFound { shot })?;
            let clip = ClipSource::Shot {
                shot,
                pinned_take: Some(take),
                output: None,
            };
            (
                clip,
                Error::TakeNotFound {
                    owner: shot.into(),
                    take,
                },
            )
        }
    };
    match project.picture(&clip) {
        Ok(Some(asset)) => Ok(Some(MediaRef {
            blob: asset.blob,
            spec: asset.spec.clone(),
        })),
        Ok(None) => Err(missing),
        Err(
            Error::AssetIsAudio { .. }
            | Error::AssetIsThreeD { .. }
            | Error::TakeIsAudioOnly { .. },
        ) => Ok(None),
        Err(error) => Err(error),
    }
}

impl Inquiry for DriftOf {
    fn subject(&self) -> AnalysisSubject {
        AnalysisSubject::Drift {
            source: self.source,
            characters: self.characters.iter().map(|(id, _)| *id).collect(),
        }
    }

    fn capabilities(&self) -> &'static [Capability] {
        match self.media {
            Some(_) => &[Capability::FaceDetection, Capability::FaceEmbedding],
            None => &[],
        }
    }

    fn about(&self) -> String {
        let media = self.media.as_ref().map(|media| media.blob);
        let characters = self.characters.iter();
        let characters: Vec<Vec<(BlobHash, Option<Crop>)>> = characters
            .map(|(_, shown)| shown.iter().map(Shown::key).collect())
            .collect();
        json(&("drift", 1, media, characters))
    }

    fn answer(&self, lab: &Lab<'_>) -> Result<String, ExecError> {
        let Some(media) = &self.media else {
            return Ok(json(&Measured {
                frames: 0,
                characters: Vec::new(),
            }));
        };
        let references: usize = self.characters.iter().map(|(_, shown)| shown.len()).sum();
        // One for where a face is and one for whose, and as much again for
        // the media.
        lab.expect_steps(references * 4);
        let identities = self
            .characters
            .iter()
            .map(|(_, shown)| identity(shown, lab));
        let identities: Vec<Option<FaceEmbedding>> = identities.collect::<Result<_, _>>()?;
        let known: Vec<&FaceEmbedding> = identities.iter().flatten().collect();
        let (frames, mut found) = match known.is_empty() {
            true => (0, Vec::new()),
            false => compare(media, &known, lab)?,
        };
        found.reverse();
        let characters = identities.iter().map(|identity| {
            identity.as_ref()?;
            found.pop()
        });
        Ok(json(&Measured {
            frames,
            characters: characters.collect(),
        }))
    }

    fn findings(&self, answer: &str, experts: &Experts) -> Option<Findings> {
        let measured: Measured = serde_json::from_str(answer).ok()?;
        let same = experts.get(&Capability::FaceEmbedding);
        let same = same.and_then(|expert| expert.same_person);
        let drift = |at: usize| {
            if self.media.is_none() {
                return Some(Drift::NotScorable {
                    why: NotScorable::NoPicture,
                });
            }
            Some(match measured.characters.get(at)? {
                Some(seen) => scored(measured.frames, seen, same),
                None => Drift::NotScorable {
                    why: NotScorable::NoFaceInReferences,
                },
            })
        };
        let characters = self.characters.iter().enumerate();
        let characters = characters.map(|(at, &(character, _))| {
            let drift = drift(at)?;
            Some(CharacterDrift { character, drift })
        });
        Some(Findings::Drift {
            source: self.source,
            characters: characters.collect::<Option<_>>()?,
        })
    }
}

/// Whose face the references that show one show, all together.
fn identity(shown: &[Shown], lab: &Lab<'_>) -> Result<Option<FaceEmbedding>, ExecError> {
    let mut embeddings = Vec::new();
    for shown in shown {
        if let [face] = &shown.faces(lab)?[..] {
            embeddings.push(shown.embedding(lab, face)?);
        }
    }
    Ok(FaceEmbedding::mean(&embeddings))
}

/// How many Frames of `media` were looked at, and how alike each of the
/// `identities` is to the face it gets in those where it gets one.
fn compare(
    media: &MediaRef,
    identities: &[&FaceEmbedding],
    lab: &Lab<'_>,
) -> Result<(u32, Vec<Seen>), ExecError> {
    let samples = lab.samples(media)?;
    let faces = lab.faces(&samples.media)?;
    let faces = faces.frames();
    if faces.len() != samples.times.len() {
        return Err(ExecError::failed(
            "the Model did not look at every Frame it was given",
        ));
    }
    lab.expect_steps(faces.iter().map(|f| f.faces.len().min(MOST_FACES)).sum());
    let mut found = vec![Vec::new(); identities.len()];
    let mut frames = lab.open(&samples.media, samples::request())?;
    for (faces, &time) in faces.iter().zip(&samples.times) {
        let frame = lab.next_frame(&mut *frames)?;
        let size = (frame.width, frame.height);
        let mut faces: Vec<&Face> = faces.faces.iter().collect();
        let large = |face: &Face| Bounds::of(face, size).size();
        faces.sort_by(|a, b| large(b).total_cmp(&large(a)));
        faces.truncate(MOST_FACES);
        let mut embeddings = Vec::new();
        for face in faces {
            let crop = Bounds::of(face, size).with_room();
            let crop = crop.to_crop(Bounds::whole(size));
            let still = lab.cut_out(&frame, crop)?;
            let landmarks = face.landmarks.within(crop, size);
            embeddings.push(lab.embedding(&still, &landmarks)?);
        }
        let alike = |identity: &&FaceEmbedding| -> Vec<Similarity> {
            embeddings.iter().map(|e| identity.similarity(e)).collect()
        };
        let alike: Vec<Vec<Similarity>> = identities.iter().map(alike).collect();
        for (character, face) in best_match(&alike).into_iter().enumerate() {
            if let Some(face) = face {
                found[character].push((time, alike[character][face]));
            }
        }
    }
    let looked_at = u32::try_from(samples.times.len()).unwrap_or(u32::MAX);
    Ok((looked_at, found))
}

/// What a Character comes to that is `seen` this alike in some of this many
/// `frames`, with `same` as how alike one person's faces are.
fn scored(frames: u32, seen: &[(Rational, Similarity)], same: Option<SamePerson>) -> Drift {
    let mut sorted: Vec<Similarity> = seen.iter().map(|(_, alike)| *alike).collect();
    sorted.sort_unstable();
    // The lower of the two in the middle, if there are two: one of the Frames
    // is that alike.
    let median = sorted.get(sorted.len().saturating_sub(1) / 2).copied();
    // The first of those that are as low.
    let lowest = seen.iter().min_by_key(|(_, alike)| *alike);
    let likeness = median.zip(lowest).map(|(median, &(at, lowest))| Likeness {
        median,
        lowest,
        lowest_at: at,
    });
    let verdict = match (likeness, same) {
        (None, _) => DriftVerdict::NotSeen,
        (Some(it), Some(same)) if it.median >= same.sure => DriftVerdict::Holds,
        (Some(it), Some(same)) if it.median < same.likely => DriftVerdict::Drifted,
        (Some(_), _) => DriftVerdict::Unsure,
    };
    Drift::Scored {
        verdict,
        frames,
        seen_in: u32::try_from(seen.len()).unwrap_or(u32::MAX),
        likeness,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alike(percent: i32) -> Similarity {
        Similarity::from_millionths(percent * 10_000).unwrap()
    }

    /// The verdict on somebody who is this alike in one Frame each second.
    fn judged(percents: &[i32]) -> (DriftVerdict, Option<Likeness>) {
        let same = SamePerson {
            likely: alike(40),
            sure: alike(60),
        };
        let seen = percents.iter().zip(0..);
        let seen: Vec<_> = seen
            .map(|(&percent, at)| (Rational::whole(at), alike(percent)))
            .collect();
        match scored(9, &seen, Some(same)) {
            Drift::Scored {
                verdict,
                frames: 9,
                seen_in,
                likeness,
            } if seen_in as usize == percents.len() => (verdict, likeness),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_typical_likeness_decides_the_verdict() {
        assert_eq!(judged(&[60]).0, DriftVerdict::Holds);
        assert_eq!(judged(&[59]).0, DriftVerdict::Unsure);
        assert_eq!(judged(&[40]).0, DriftVerdict::Unsure);
        assert_eq!(judged(&[39]).0, DriftVerdict::Drifted);
        assert_eq!(judged(&[90, 10, 80]).0, DriftVerdict::Holds);
        assert_eq!(judged(&[]), (DriftVerdict::NotSeen, None));
    }

    #[test]
    fn the_lowest_is_told_with_the_first_time_it_was_that_low() {
        let likeness = judged(&[90, 20, 70, 20]).1.unwrap();
        assert_eq!(likeness.median, alike(20));
        assert_eq!(likeness.lowest, alike(20));
        assert_eq!(likeness.lowest_at, Rational::whole(1));
    }
}
