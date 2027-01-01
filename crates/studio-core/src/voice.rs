//! Voices: the named speaking identities of a project (ADR-0027). A Voice
//! belongs to no Provider: it is a description, sounds of somebody speaking, and
//! the voices that Providers have for it.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::AccountHash;
use crate::asset::{Asset, AssetId};
use crate::character::CharacterId;
use crate::cloning::VoiceClone;
use crate::error::Error;
use crate::fitting::seconds;
use crate::media::MediaSpec;
use crate::model::Project;
use crate::ordered::{self, NameProblem};
use crate::providers::ProviderId;
use crate::time::{Rational, TimeRange};

/// A Voice's id within its project. Like Character ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct VoiceId(pub u64);

impl fmt::Display for VoiceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Somebody who speaks, the same in every Shot and Cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Voice {
    pub id: VoiceId,
    /// No other Voice of the project has it.
    pub name: String,
    /// What it is like, in words. That alone can't speak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The sounds of it, in order. An Endpoint that takes fewer gets the first
    /// ones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<VoiceReference>,
    /// The voices that Providers have for it. Of those in one set the first
    /// that can be used is, which the last one added is put before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<VoiceBinding>,
}

/// One sound of a Voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct VoiceReference {
    /// An audio Asset.
    pub asset: AssetId,
    /// The part of it to go by. Without one it is all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TimeRange>,
}

/// A voice that a Provider has, which a Voice speaks with there. It holds for
/// every Endpoint of the Provider that has the same set of voices.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct VoiceBinding {
    #[serde(flatten)]
    pub voice: ProviderVoice,
    #[serde(flatten)]
    pub made: VoiceMade,
}

/// A voice as its Provider knows it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ProviderVoice {
    pub provider: ProviderId,
    /// Which of the Provider's sets of voices it is in, as its Endpoints declare
    /// it. A Provider that has a single one doesn't name it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    /// The Provider's own id of it.
    pub voice_id: String,
}

impl fmt::Display for ProviderVoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (provider, voice_id) = (&self.provider, &self.voice_id);
        write!(f, "the voice {voice_id:?} of {:?}", provider.0)?;
        match &self.set {
            Some(set) => write!(f, " among its {set:?}"),
            None => Ok(()),
        }
    }
}

/// A ready-made voice offered by a Provider, from a free query before it is
/// bound to any project [`Voice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReadyMadeVoice {
    /// How the Provider knows it, for a [`VoiceBinding`].
    pub voice: ProviderVoice,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the Provider offers a sample sound to hear it by.
    pub has_sample: bool,
}

/// How the voice of a [`VoiceBinding`] came to be.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "made", rename_all = "snake_case")]
pub enum VoiceMade {
    /// The Provider offers it, to every account.
    ReadyMade,
    /// The Provider made it from the sounds of the Voice, for `account` alone.
    /// The project's `clones` say whether it is still there.
    Cloned { account: AccountHash },
}

/// A Voice, and which Characters speak in it, if any does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SpokenVoice {
    #[serde(flatten)]
    pub voice: Voice,
    /// Those that own it, in the order of the cast.
    pub characters: Vec<CharacterId>,
}

/// Why a Voice can't be as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum VoiceProblem {
    #[error("its name is blank")]
    BlankName,
    #[error("Voice {voice} is already named {name:?}")]
    NameTaken { name: String, voice: VoiceId },
    #[error("Asset {asset}, a reference, does not exist")]
    UnknownAsset { asset: AssetId },
    #[error("Asset {asset}, a reference, is not audio")]
    NotAudio { asset: AssetId },
    #[error("the range of Asset {asset}, {}, has nothing in it", in_words(.range))]
    EmptyRange { asset: AssetId, range: TimeRange },
    /// Some of the range lies outside its sound, which is this long.
    #[error(
        "the range of Asset {asset}, {}, is not inside its {}",
        in_words(.range),
        seconds(*.duration)
    )]
    RangeOutside {
        asset: AssetId,
        range: TimeRange,
        duration: Rational,
    },
    #[error("a binding needs a Provider and the id of one of its voices")]
    BlankBinding,
    #[error("it isn't bound to {voice}")]
    NotBound {
        #[serde(flatten)]
        voice: ProviderVoice,
    },
}

impl VoiceReference {
    /// Whether it is audio among the project's `assets`, with a range that is
    /// some of it.
    fn check(&self, assets: &[Asset]) -> Result<(), VoiceProblem> {
        let asset = self.asset;
        let found = assets.iter().find(|a| a.id == asset);
        let found = found.ok_or(VoiceProblem::UnknownAsset { asset })?;
        let MediaSpec::Audio(audio) = &found.spec else {
            return Err(VoiceProblem::NotAudio { asset });
        };
        let Some(range) = self.range else {
            return Ok(());
        };
        if range.start >= range.end {
            return Err(VoiceProblem::EmptyRange { asset, range });
        }
        if range.start < Rational::ZERO || range.end > audio.duration {
            return Err(VoiceProblem::RangeOutside {
                asset,
                range,
                duration: audio.duration,
            });
        }
        Ok(())
    }
}

impl ProviderVoice {
    /// As it is kept: without the spaces that come along when an id is pasted.
    pub(crate) fn kept(self) -> Result<ProviderVoice, VoiceProblem> {
        let trimmed = |text: String| text.trim().to_owned();
        let kept = ProviderVoice {
            provider: ProviderId(trimmed(self.provider.0)),
            set: self.set.map(trimmed).filter(|set| !set.is_empty()),
            voice_id: trimmed(self.voice_id),
        };
        if kept.provider.0.is_empty() || kept.voice_id.is_empty() {
            return Err(VoiceProblem::BlankBinding);
        }
        Ok(kept)
    }

    pub(crate) fn is_in_the_set_of(&self, other: &ProviderVoice) -> bool {
        self.provider == other.provider && self.set == other.set
    }
}

impl Project {
    pub fn voice(&self, voice: VoiceId) -> Result<&Voice, Error> {
        let found = self.voices.iter().find(|found| found.id == voice);
        found.ok_or(Error::VoiceNotFound { voice })
    }

    /// The Voices, each with the Characters that own it.
    pub fn spoken_voices(&self) -> Vec<SpokenVoice> {
        let spoken = |voice: &Voice| SpokenVoice {
            voice: voice.clone(),
            characters: self.speaking_in(voice.id),
        };
        self.voices.iter().map(spoken).collect()
    }

    /// `name` as it is kept if the Voice `id` takes it, or a new one does if that
    /// is `None`; or why it can't.
    pub fn voice_name(&self, id: Option<VoiceId>, name: &str) -> Result<String, VoiceProblem> {
        usable_name(&self.voices, id, name)
    }

    fn speaking_in(&self, voice: VoiceId) -> Vec<CharacterId> {
        let own = self.characters.iter().filter(|c| c.voice == Some(voice));
        own.map(|character| character.id).collect()
    }

    /// The bindings of the Voice `id` once `voice` is one: to a clone if the
    /// project has it as that, and else to a ready-made voice. Of each set a
    /// Voice has one ready-made voice and one clone for each account, so it
    /// takes the place of another such. It goes before all others of its set.
    pub(crate) fn bindings_with(
        &self,
        id: VoiceId,
        voice: ProviderVoice,
    ) -> Result<Vec<VoiceBinding>, Error> {
        let voice = voice.kept()?;
        let clone = self.clones.iter().find(|clone| clone.voice == voice);
        let made = clone.map_or(VoiceMade::ReadyMade, |clone| VoiceMade::Cloned {
            account: clone.account,
        });
        let mut bindings = self.voice(id)?.bindings.clone();
        let is_rival = |b: &VoiceBinding| b.voice.is_in_the_set_of(&voice);
        let place = bindings.iter().position(is_rival);
        bindings.retain(|b| !(is_rival(b) && b.made == made));
        let place = place.unwrap_or(bindings.len());
        bindings.insert(place, VoiceBinding { voice, made });
        Ok(bindings)
    }

    /// The clones that there are of the Voice `id`, whether it is bound to them
    /// or not.
    pub fn clones_of(&self, id: VoiceId) -> impl Iterator<Item = &VoiceClone> {
        let clones = self.clones.iter();
        clones.filter(move |clone| clone.cloned_from == id)
    }

    /// The bindings of the Voice `id` without that to `voice`.
    pub(crate) fn bindings_without(
        &self,
        id: VoiceId,
        voice: ProviderVoice,
    ) -> Result<Vec<VoiceBinding>, Error> {
        let voice = voice.kept()?;
        let mut bindings = self.voice(id)?.bindings.clone();
        let before = bindings.len();
        bindings.retain(|binding| binding.voice != voice);
        if bindings.len() == before {
            return Err(Error::from(VoiceProblem::NotBound { voice }));
        }
        Ok(bindings)
    }

    /// Puts `voice` at `index` among the Voices, or after the last, and gives it
    /// to `characters`.
    pub(crate) fn insert_voice(
        &mut self,
        mut voice: Voice,
        index: Option<usize>,
        characters: &[CharacterId],
    ) -> Result<(), Error> {
        let id = voice.id;
        if self.voice(id).is_ok() {
            return Err(Error::Internal {
                message: format!("Voice {id} already exists"),
            });
        }
        voice.name = usable_name(&self.voices, Some(id), &voice.name)?;
        ordered::put_back(&mut self.voices, voice, index);
        for character in &mut self.characters {
            if characters.contains(&character.id) {
                character.voice = Some(id);
            }
        }
        Ok(())
    }

    /// Takes a Voice away, also from the Characters that own it. Says where it
    /// was, and who they are.
    pub(crate) fn remove_voice(
        &mut self,
        id: VoiceId,
    ) -> Result<(Voice, usize, Vec<CharacterId>), Error> {
        let index = self.voices.iter().position(|voice| voice.id == id);
        let index = index.ok_or(Error::VoiceNotFound { voice: id })?;
        let characters = self.speaking_in(id);
        for character in &mut self.characters {
            character.voice = character.voice.filter(|&voice| voice != id);
        }
        Ok((self.voices.remove(index), index, characters))
    }
}

/// `range` for a message.
fn in_words(range: &TimeRange) -> String {
    let (start, end) = (seconds(range.start), seconds(range.end));
    format!("from {start} to {end}")
}

/// `name` as it is kept, if the Voice `id`, or a new one, can have it among
/// `voices`.
fn usable_name(voices: &[Voice], id: Option<VoiceId>, name: &str) -> Result<String, VoiceProblem> {
    let others = voices.iter().map(|other| (other.id, &*other.name));
    ordered::unique_name(others, id, name).map_err(|problem| match problem {
        NameProblem::Blank => VoiceProblem::BlankName,
        NameProblem::Taken { name, by } => VoiceProblem::NameTaken { name, voice: by },
    })
}

/// Gives a Voice another name, and returns the one it had.
pub(crate) fn rename(voices: &mut [Voice], id: VoiceId, name: &str) -> Result<String, Error> {
    find(voices, id)?;
    let name = usable_name(voices, Some(id), name)?;
    Ok(std::mem::replace(&mut find(voices, id)?.name, name))
}

/// Describes a Voice so, and returns how it was described. Blank words describe
/// nothing.
pub(crate) fn describe(
    voices: &mut [Voice],
    id: VoiceId,
    description: Option<String>,
) -> Result<Option<String>, Error> {
    let voice = find(voices, id)?;
    let description = description.filter(|text| !text.trim().is_empty());
    Ok(std::mem::replace(&mut voice.description, description))
}

/// Gives a Voice these references instead, and returns those it had.
pub(crate) fn set_references(
    voices: &mut [Voice],
    id: VoiceId,
    references: Vec<VoiceReference>,
    assets: &[Asset],
) -> Result<Vec<VoiceReference>, Error> {
    let voice = find(voices, id)?;
    for reference in &references {
        reference.check(assets)?;
    }
    Ok(std::mem::replace(&mut voice.references, references))
}

/// Gives a Voice these bindings instead, and returns those it had.
pub(crate) fn set_bindings(
    voices: &mut [Voice],
    id: VoiceId,
    bindings: Vec<VoiceBinding>,
) -> Result<Vec<VoiceBinding>, Error> {
    let voice = find(voices, id)?;
    Ok(std::mem::replace(&mut voice.bindings, bindings))
}

fn find(voices: &mut [Voice], id: VoiceId) -> Result<&mut Voice, Error> {
    let found = voices.iter_mut().find(|voice| voice.id == id);
    found.ok_or(Error::VoiceNotFound { voice: id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blobs::BlobHash;
    use crate::media::AudioSpec;

    /// Asset 1, a sound of ten seconds.
    fn recording() -> Vec<Asset> {
        vec![Asset {
            correction: Default::default(),
            id: AssetId(1),
            name: "mara.wav".to_owned(),
            blob: BlobHash::of(b"wav"),
            spec: MediaSpec::Audio(AudioSpec {
                codec: "pcm_s16le".to_owned(),
                sample_rate: 48_000,
                channels: 1,
                duration: Rational::whole(10),
            }),
            user_media: true,
            made_with: Vec::new(),
        }]
    }

    #[test]
    fn a_range_is_some_of_its_sound() {
        let asset = AssetId(1);
        let check = |start, end| {
            let (start, end) = (Rational::whole(start), Rational::whole(end));
            let range = TimeRange { start, end };
            let of_it = VoiceReference {
                asset,
                range: Some(range),
            };
            (range, of_it.check(&recording()))
        };
        for (start, end) in [(0, 10), (0, 1), (9, 10)] {
            assert_eq!(check(start, end).1, Ok(()), "{start} to {end}");
        }
        for (start, end) in [(3, 3), (4, 3), (12, 11)] {
            let (range, checked) = check(start, end);
            assert_eq!(checked, Err(VoiceProblem::EmptyRange { asset, range }));
        }
        for (start, end) in [(-1, 3), (9, 11), (10, 11)] {
            let (range, checked) = check(start, end);
            let duration = Rational::whole(10);
            let problem = VoiceProblem::RangeOutside {
                asset,
                range,
                duration,
            };
            assert_eq!(checked, Err(problem));
        }
    }

    #[test]
    fn a_refused_range_is_told_exactly() {
        let near = TimeRange {
            start: Rational::ZERO,
            end: Rational::new(10_001, 1000).unwrap(),
        };
        let problem = VoiceProblem::RangeOutside {
            asset: AssetId(1),
            range: near,
            duration: Rational::whole(10),
        };
        let told = "the range of Asset 1, from 0 s to 10.001 s, is not inside its 10 s";
        assert_eq!(problem.to_string(), told);
    }

    #[test]
    fn a_pasted_voice_id_loses_the_spaces_around_it() {
        let of = |provider: &str, set: Option<&str>, voice_id: &str| ProviderVoice {
            provider: ProviderId(provider.to_owned()),
            set: set.map(str::to_owned),
            voice_id: voice_id.to_owned(),
        };
        let kept = of("elevenlabs", Some(" "), " abc\n").kept();
        assert_eq!(kept, Ok(of("elevenlabs", None, "abc")));
        for blank in [of(" ", None, "abc"), of("elevenlabs", None, " ")] {
            assert_eq!(blank.kept(), Err(VoiceProblem::BlankBinding));
        }
    }
}
