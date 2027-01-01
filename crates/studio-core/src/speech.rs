//! Speaking at compile (ADR-0027): whose Voice a Node speaks in, how an
//! Endpoint takes one, and what it is then told of it. A Voice reaches an
//! Endpoint as one of its Provider's own voices, which the Voice is bound to,
//! or as the sounds of it to go by.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::accounts::KnownAccounts;
use crate::asset::AssetId;
use crate::blobs::BlobHash;
use crate::character::CharacterId;
use crate::cloning::CloneGap;
use crate::compile::{CompileWarning, LANGUAGE_PARAM, WORDS_PARAM};
use crate::error::Error;
use crate::exec::MediaRef;
use crate::fitting::{LimitUnmet, count, seconds};
use crate::graph::ParamValue;
use crate::model::Project;
use crate::owner::Owner;
use crate::providers::ProviderId;
use crate::time::{Rational, TimeRange};
use crate::voice::{ProviderVoice, Voice, VoiceId, VoiceMade};

/// Who speaks: a Voice, or whichever one a Character has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceChoice {
    Voice(VoiceId),
    /// It speaks in the Voice it has at compile, so giving it another reaches
    /// every line of it.
    Character(CharacterId),
}

/// What an Endpoint that speaks takes, and how much text any takes. The default
/// is no Voice at all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SpeechLimits {
    /// The set of its Provider's voices that it speaks in, for a Voice that is
    /// bound to one of them. `None` if it has none of its own. Of one that
    /// clones voices it is the set that the clone goes into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_voices: Option<VoiceSet>,
    /// The most sounds of a Voice that it takes to go by, or to clone. 0 if it
    /// takes none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub references: u32,
    /// How long those sounds have to be.
    #[serde(default, skip_serializing_if = "ReferenceLengths::is_any")]
    pub reference_lengths: ReferenceLengths,
    /// The languages it speaks, each a tag such as `en` or `pt-BR`. Empty if
    /// it doesn't say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// Whether it has to be told which of them a text is in, as it can't tell
    /// by the text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_language: bool,
    /// The longest text it takes, in characters. Any without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest_text: Option<u32>,
    /// Whether it says when each word is said, every time there is one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub words: bool,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// How long the sounds of a Voice have to be that an Endpoint goes by, in
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReferenceLengths {
    /// The least that each of them lasts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortest: Option<Rational>,
    /// The most that each of them lasts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest: Option<Rational>,
    /// The least that all of them last together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortest_together: Option<Rational>,
}

impl ReferenceLengths {
    fn is_any(&self) -> bool {
        *self == ReferenceLengths::default()
    }

    /// Whether sounds of the `given` lengths will do.
    fn hold(&self, given: &[Rational]) -> Result<(), VoiceGap> {
        if let Some(shortest) = self.shortest
            && let Some(&given) = given.iter().find(|&&given| given < shortest)
        {
            return Err(VoiceGap::ReferenceTooShort { given, shortest });
        }
        if let Some(longest) = self.longest
            && let Some(&given) = given.iter().find(|&&given| given > longest)
        {
            return Err(VoiceGap::ReferenceTooLong { given, longest });
        }
        if let Some(shortest) = self.shortest_together {
            // More than can be counted is long enough.
            let all = given
                .iter()
                .try_fold(Rational::ZERO, |all, &given| all.checked_add(given));
            if let Some(given) = all.filter(|&all| all < shortest) {
                return Err(VoiceGap::ReferencesTooShort { given, shortest });
            }
        }
        Ok(())
    }
}

/// The voices that some of a Provider's Endpoints share.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct VoiceSet {
    /// What [`ProviderVoice::set`] calls it. `None` if it is the Provider's
    /// only one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a Node that speaks asks of an Endpoint, beside its text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpeechWish {
    /// `None` if something is wrong with it.
    pub voice: Option<VoiceWish>,
    /// The language of the text, as a tag. `None` leaves it to the Model.
    pub language: Option<String>,
    /// Whether it must come with its Word Timings.
    pub words: bool,
}

/// The Voice that a Node speaks in, and what there is of it to go by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceWish {
    pub voice: VoiceId,
    pub name: String,
    /// The Providers' voices that may be used for it.
    pub bindings: Vec<ProviderVoice>,
    /// Those that can't be used, and why.
    pub absent: Vec<AbsentClone>,
    /// How long each of the sounds of it is, in seconds.
    pub references: Vec<Rational>,
    /// Whether `bindings` and `references` are what an Endpoint was already
    /// chosen by, and not all there is: another may only speak in the same.
    pub settled: bool,
}

/// A clone that a Voice is bound to and that counts as if there were none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsentClone {
    pub voice: ProviderVoice,
    pub gap: CloneGap,
    /// How many of the voices that may be used the Voice prefers to it.
    pub after: usize,
}

/// How an Endpoint would speak in a Voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FittedVoice {
    /// In this voice of its Provider's.
    Bound(ProviderVoice),
    /// By as many of the sounds of it: always the first ones.
    References(u32),
}

/// Why an Endpoint can't speak in a Voice.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceGap {
    /// It speaks only in its Provider's own voices.
    #[error("it speaks only in its Provider's own voices, and the Voice isn't bound to one")]
    NotBound,
    /// It speaks only by sounds of a Voice.
    #[error("it speaks only from a recording, and the Voice has none")]
    NoReferences,
    /// It could do either.
    #[error("the Voice isn't bound to one of its Provider's voices, and has no recording")]
    Neither,
    /// One of the sounds it would be sent is too short, in seconds.
    #[error(
        "one of the Voice's recordings lasts {}, and each has to last at least {}",
        seconds(just_under(*given)),
        seconds(*shortest)
    )]
    ReferenceTooShort { given: Rational, shortest: Rational },
    /// One of the sounds it would be sent is too long, in seconds. A part of it
    /// may do.
    #[error(
        "one of the Voice's recordings lasts {}, and each may last at most {}. A part of it can \
         be chosen",
        seconds(just_over(*given)),
        seconds(*longest)
    )]
    ReferenceTooLong { given: Rational, longest: Rational },
    /// The sounds it would be sent are too short together, in seconds.
    #[error(
        "the Voice's recordings last {} together, and it needs at least {}",
        seconds(just_under(*given)),
        seconds(*shortest)
    )]
    ReferencesTooShort { given: Rational, shortest: Rational },
    /// The Voice is bound to a clone that its Provider made, which can't be
    /// used now, and the Endpoint takes no recording or there is none.
    #[error("the Voice's clone there can't be used: {gap}{}", remedy(.gap))]
    CloneAbsent { gap: CloneGap },
    /// The Voice was already settled to be told in a way that it doesn't
    /// take. It may be able to speak in it, but it wouldn't sound the same.
    #[error("it would speak in another voice than the one chosen")]
    OtherVoice,
}

/// `time`, or the whole millisecond before it: what is too short by a sample
/// isn't to read as long enough.
fn just_under(time: Rational) -> Rational {
    let millis = i128::from(time.num()) * 1000 / i128::from(time.den());
    in_millis(millis).unwrap_or(time)
}

/// `time`, or the whole millisecond after it.
fn just_over(time: Rational) -> Rational {
    let (num, den) = (i128::from(time.num()) * 1000, i128::from(time.den()));
    in_millis((num + den - 1) / den).unwrap_or(time)
}

fn in_millis(millis: i128) -> Option<Rational> {
    Rational::new(i64::try_from(millis).ok()?, 1000).ok()
}

fn remedy(gap: &CloneGap) -> &'static str {
    match gap.needs_another_clone() {
        true => ". Clone the Voice again to speak there",
        false => "",
    }
}

/// As a count of what is in memory.
fn to_usize(count: u32) -> usize {
    usize::try_from(count).unwrap_or(usize::MAX)
}

impl VoiceWish {
    /// Leaves of this only what the Endpoint chosen speaks by. That is what
    /// the cache key covers, so another Endpoint may use nothing else.
    pub(crate) fn settle(&mut self, chosen: &FittedVoice) {
        self.settled = true;
        self.absent = Vec::new();
        match chosen {
            FittedVoice::Bound(voice) => {
                self.bindings = vec![voice.clone()];
                self.references = Vec::new();
            }
            FittedVoice::References(sent) => {
                self.bindings = Vec::new();
                self.references.truncate(to_usize(*sent));
            }
        }
    }
}

impl SpeechLimits {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == SpeechLimits::default()
    }

    /// How an Endpoint of `provider` with these limits would speak as `wished`
    /// or why it can't. A voice of its own goes before the sounds of one. `None`
    /// if the wish has no Voice.
    pub(crate) fn fit(
        &self,
        provider: &ProviderId,
        wished: &SpeechWish,
    ) -> Result<Option<FittedVoice>, LimitUnmet> {
        let voice = wished.voice.as_ref();
        let voice = voice
            .map(|wish| self.speak_in(provider, wish))
            .transpose()?;
        match &wished.language {
            Some(asked) if !self.speaks(asked) => {
                return Err(LimitUnmet::Language {
                    asked: asked.clone(),
                    offered: self.languages.clone(),
                });
            }
            None if self.needs_language => return Err(LimitUnmet::LanguageNeeded),
            _ => {}
        }
        if wished.words && !self.words {
            return Err(LimitUnmet::Words);
        }
        Ok(voice)
    }

    /// Whether a text of `given` characters isn't too long for it.
    pub fn take_text(&self, given: u32) -> Result<(), LimitUnmet> {
        match self.longest_text {
            Some(most) if given > most => Err(LimitUnmet::TextLength { given, most }),
            _ => Ok(()),
        }
    }

    /// Those of a Voice's `references` that the Endpoint is sent, which are the
    /// first ones, and those that it has no room for.
    pub fn sent_of<'a, R>(&self, references: &'a [R]) -> (&'a [R], &'a [R]) {
        references.split_at(references.len().min(to_usize(self.references)))
    }

    fn speak_in(&self, provider: &ProviderId, wish: &VoiceWish) -> Result<FittedVoice, LimitUnmet> {
        let is_own = |voice: &ProviderVoice| {
            let set = self.own_voices.as_ref();
            set.is_some_and(|set| voice.provider == *provider && voice.set == set.name)
        };
        if let Some(bound) = wish.bindings.iter().find(|bound| is_own(bound)) {
            return Ok(FittedVoice::Bound(bound.clone()));
        }
        let cannot = |why| LimitUnmet::Voice {
            voice: wish.voice,
            name: wish.name.clone(),
            why,
        };
        let (sent, _) = self.sent_of(&wish.references);
        if !sent.is_empty() {
            self.reference_lengths.hold(sent).map_err(cannot)?;
            return Ok(FittedVoice::References(count(sent.len())));
        }
        // One that the user only has to wait for, or to allow, before one that
        // they would have to pay for again.
        let absent = wish.absent.iter().filter(|absent| is_own(&absent.voice));
        let absent = absent.min_by_key(|absent| absent.gap.needs_another_clone());
        Err(cannot(match (&self.own_voices, self.references, absent) {
            _ if wish.settled => VoiceGap::OtherVoice,
            (_, _, Some(AbsentClone { gap, .. })) => VoiceGap::CloneAbsent { gap: gap.clone() },
            (Some(_), 0, None) => VoiceGap::NotBound,
            (Some(_), _, None) => VoiceGap::Neither,
            (None, _, None) => VoiceGap::NoReferences,
        }))
    }

    /// Whether it says it speaks `asked`.
    fn speaks(&self, asked: &str) -> bool {
        let offered = self.languages.iter().map(String::as_str);
        self.languages.is_empty() || offered_language(offered, asked).is_some()
    }
}

/// The first of the `offered` languages that is `asked`, or one of which that is
/// a kind or the other way around: `pt` and `pt-BR` go together, and `pt-BR` and
/// `pt-PT` don't.
pub fn offered_language<'a>(
    offered: impl IntoIterator<Item = &'a str>,
    asked: &str,
) -> Option<&'a str> {
    let is_it = |offered: &&str| {
        let mut parts = offered.split('-').zip(asked.split('-'));
        parts.all(|(offered, asked)| offered.eq_ignore_ascii_case(asked))
    };
    offered.into_iter().find(is_it)
}

/// The language that a Node with these `params` asks for, as a tag. `None` if
/// it leaves that to the Model.
pub fn spoken_language(params: &BTreeMap<String, ParamValue>) -> Option<&str> {
    match params.get(LANGUAGE_PARAM) {
        Some(ParamValue::Text(tag)) => Some(tag.trim()).filter(|tag| !tag.is_empty()),
        _ => None,
    }
}

/// Whether a Node with these `params` insists on Word Timings.
pub(crate) fn insists_on_words(params: &BTreeMap<String, ParamValue>) -> bool {
    params.get(WORDS_PARAM) == Some(&ParamValue::Bool(true))
}

/// How many characters `text` has, as Providers count and bill them.
pub fn text_length(text: &str) -> u32 {
    count(text.chars().count())
}

/// The Voice of a Node as compile resolved it, with what the Node's Endpoint
/// is told of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagVoice {
    pub voice: VoiceId,
    /// Its name as of compile. No Endpoint is told it.
    pub name: String,
    /// The Character whose Voice it is, if the Node names that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<CharacterId>,
    #[serde(flatten)]
    pub told: ToldVoice,
}

/// How an Endpoint is told which Voice to speak in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "told", rename_all = "snake_case")]
pub enum ToldVoice {
    /// By the id of one of its Provider's own voices, which the Voice is
    /// bound to.
    Bound { bound_to: ProviderVoice },
    /// By sounds of it.
    References {
        /// Those that are sent, in order.
        sent: Vec<DagVoiceReference>,
        /// Those the Endpoint has no room for.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left_out: Vec<DagVoiceReference>,
    },
}

/// A reference of a [`DagVoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagVoiceReference {
    pub asset: AssetId,
    /// The part of it that is sent. Without one it is all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TimeRange>,
    /// The media of the Asset.
    pub media: MediaRef,
}

/// A recording of somebody whose voice is used: a file, or the part of it in
/// which they are heard. Somebody else may be heard in the rest.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct VoiceRecording {
    pub recording: BlobHash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TimeRange>,
}

impl DagVoiceReference {
    /// How long what is sent of it is, in seconds.
    fn length(&self) -> Rational {
        let all = || self.media.spec.sound().map(|sound| sound.duration);
        let part = |range: TimeRange| range.end.checked_sub(range.start);
        self.range.map_or_else(all, part).unwrap_or_default()
    }
}

impl DagVoice {
    /// The sounds of it that its Endpoint is sent, in order.
    pub fn sent(&self) -> &[DagVoiceReference] {
        match &self.told {
            ToldVoice::Bound { .. } => &[],
            ToldVoice::References { sent, .. } => sent,
        }
    }

    /// All of the recordings of it, if its Endpoint is sent any. Another may
    /// take more of them.
    pub(crate) fn recordings(&self) -> Vec<VoiceRecording> {
        let ToldVoice::References { sent, left_out } = &self.told else {
            return Vec::new();
        };
        let all = sent.iter().chain(left_out);
        let recordings = all.map(|reference| VoiceRecording {
            recording: reference.media.blob,
            range: reference.range,
        });
        recordings.collect()
    }

    /// What the user should know of how it is told, where the Voice is bound
    /// to a voice of `bindings`, and to those `absent`.
    fn warnings(
        &self,
        bindings: &[ProviderVoice],
        absent: Vec<AbsentClone>,
    ) -> Vec<CompileWarning> {
        let (voice, name) = (self.voice, &self.name);
        let clone_absent = |absent: AbsentClone| CompileWarning::CloneAbsent {
            voice,
            name: name.clone(),
            clone: absent.voice,
            gap: absent.gap,
        };
        let (sent, left_out) = match &self.told {
            ToldVoice::References { sent, left_out } => (sent, left_out),
            ToldVoice::Bound { bound_to } => {
                let place = bindings.iter().position(|bound| bound == bound_to);
                let is_preferred = |absent: &AbsentClone| {
                    absent.voice.is_in_the_set_of(bound_to)
                        && place.is_some_and(|place| absent.after <= place)
                };
                let absent = absent.into_iter().filter(is_preferred);
                return absent.map(clone_absent).collect();
            }
        };
        let unlike = (!bindings.is_empty()).then(|| CompileWarning::VoiceNotAsBound {
            voice,
            name: name.clone(),
        });
        let short = (!left_out.is_empty()).then(|| CompileWarning::VoiceReferencesLeftOut {
            voice,
            name: name.clone(),
            sent: count(sent.len()),
            left_out: count(left_out.len()),
        });
        let absent = absent.into_iter().map(clone_absent);
        unlike.into_iter().chain(absent).chain(short).collect()
    }

    /// Has it told as `fitted` to another Endpoint, which takes it in the same
    /// way: by the same voice, or by no more of its sounds.
    pub(crate) fn tell(&mut self, fitted: &FittedVoice) {
        if let (ToldVoice::References { sent, left_out }, FittedVoice::References(most)) =
            (&mut self.told, fitted)
        {
            let mut rest = sent.split_off(to_usize(*most).min(sent.len()));
            rest.append(left_out);
            *left_out = rest;
        }
    }
}

/// The Voice of a Node before it is known which Endpoint is to speak in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VoiceOnOffer {
    pub(crate) voice: VoiceId,
    pub(crate) name: String,
    pub(crate) character: Option<CharacterId>,
    pub(crate) bindings: Vec<ProviderVoice>,
    pub(crate) absent: Vec<AbsentClone>,
    pub(crate) references: Vec<DagVoiceReference>,
}

impl Project {
    /// All there is to tell an Endpoint of `voice`, one of this project's,
    /// where this is known of the `accounts`. The error is a reference that
    /// the project lacks.
    pub(crate) fn voice_on_offer(
        &self,
        voice: &Voice,
        accounts: &KnownAccounts,
    ) -> Result<VoiceOnOffer, AssetId> {
        let references = voice.references.iter().map(|reference| {
            let (asset, range) = (reference.asset, reference.range);
            let found = self.asset(asset).map_err(|_| asset)?;
            Ok(DagVoiceReference {
                asset,
                range,
                media: MediaRef {
                    blob: found.blob,
                    spec: found.spec.clone(),
                },
            })
        });
        let (mut bindings, mut absent) = (Vec::new(), Vec::new());
        for binding in &voice.bindings {
            let voice = binding.voice.clone();
            match CloneGap::of(binding, &self.clones, accounts) {
                None => bindings.push(voice),
                Some(gap) => absent.push(AbsentClone {
                    voice,
                    gap,
                    after: bindings.len(),
                }),
            }
        }
        Ok(VoiceOnOffer {
            voice: voice.id,
            name: voice.name.clone(),
            character: None,
            bindings,
            absent,
            references: references.collect::<Result<_, _>>()?,
        })
    }
}

impl Project {
    /// The Providers that have a clone of some Voice that speaks in the Node
    /// Graph of `owner`.
    pub(crate) fn cloners_of(&self, owner: Owner) -> Result<BTreeSet<ProviderId>, Error> {
        let params = self.owned(owner)?.graph.nodes.iter();
        let params = params.flat_map(|node| node.params.values());
        let voices = params.filter_map(|param| match param {
            ParamValue::Voice(Some(VoiceChoice::Voice(voice))) => Some(*voice),
            ParamValue::Voice(Some(VoiceChoice::Character(character))) => {
                let mut cast = self.characters.iter();
                cast.find(|one| one.id == *character)?.voice
            }
            _ => None,
        });
        let voices = voices.filter_map(|voice| self.voice(voice).ok());
        let bindings = voices.flat_map(|voice| &voice.bindings);
        let clones = bindings.filter(|binding| binding.made != VoiceMade::ReadyMade);
        Ok(clones.map(|clone| clone.voice.provider.clone()).collect())
    }
}

impl VoiceOnOffer {
    pub(crate) fn wish(&self) -> VoiceWish {
        VoiceWish {
            voice: self.voice,
            name: self.name.clone(),
            bindings: self.bindings.clone(),
            absent: self.absent.clone(),
            references: self.references.iter().map(|sound| sound.length()).collect(),
            settled: false,
        }
    }

    /// As the Endpoint is told it that it was `fitted` to, and what the user
    /// should know of that.
    pub(crate) fn told(self, fitted: &FittedVoice) -> (DagVoice, Vec<CompileWarning>) {
        let mut voice = DagVoice {
            voice: self.voice,
            name: self.name,
            character: self.character,
            told: match fitted {
                FittedVoice::Bound(bound_to) => ToldVoice::Bound {
                    bound_to: bound_to.clone(),
                },
                FittedVoice::References(_) => ToldVoice::References {
                    sent: self.references,
                    left_out: Vec::new(),
                },
            },
        };
        voice.tell(fitted);
        let warnings = voice.warnings(&self.bindings, self.absent);
        (voice, warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(id: &str) -> ProviderId {
        ProviderId(id.to_owned())
    }

    fn bound(at: &str, set: Option<&str>) -> ProviderVoice {
        ProviderVoice {
            provider: provider(at),
            set: set.map(str::to_owned),
            voice_id: "rachel".to_owned(),
        }
    }

    /// With as many `references` of ten seconds each.
    fn wish(bindings: &[ProviderVoice], references: usize) -> VoiceWish {
        VoiceWish {
            voice: VoiceId(1),
            name: "Mara".to_owned(),
            bindings: bindings.to_vec(),
            absent: Vec::new(),
            references: vec![Rational::whole(10); references],
            settled: false,
        }
    }

    /// Of an Endpoint that speaks in `own` voices and by as many `references`.
    fn limits(own: Option<Option<&str>>, references: u32) -> SpeechLimits {
        SpeechLimits {
            own_voices: own.map(|name| VoiceSet {
                name: name.map(str::to_owned),
            }),
            references,
            ..SpeechLimits::default()
        }
    }

    /// How an Endpoint of `test` with `limits` speaks in `voice`.
    fn spoken(limits: &SpeechLimits, voice: VoiceWish) -> Result<FittedVoice, VoiceGap> {
        let wished = SpeechWish {
            voice: Some(voice),
            language: None,
            words: false,
        };
        match limits.fit(&provider("test"), &wished) {
            Ok(fitted) => Ok(fitted.expect("a Voice was wished for")),
            Err(LimitUnmet::Voice { why, .. }) => Err(why),
            Err(other) => panic!("{other}"),
        }
    }

    #[test]
    fn a_binding_goes_before_references_and_only_where_it_holds() {
        let (ours, theirs) = (bound("test", None), bound("other", None));
        let both = limits(Some(None), 2);
        let by = |references| Ok(FittedVoice::References(references));

        let own = Ok(FittedVoice::Bound(ours.clone()));
        assert_eq!(spoken(&both, wish(&[theirs.clone(), ours], 3)), own);
        assert_eq!(spoken(&both, wish(std::slice::from_ref(&theirs), 3)), by(2));
        assert_eq!(spoken(&limits(None, 5), wish(&[], 3)), by(3));
        let other_set = wish(&[bound("test", Some("classic"))], 1);
        assert_eq!(spoken(&both, other_set.clone()), by(1));
        assert!(matches!(
            spoken(&limits(Some(Some("classic")), 0), other_set),
            Ok(FittedVoice::Bound(_))
        ));
    }

    #[test]
    fn an_endpoint_that_can_not_speak_in_a_voice_says_what_is_missing() {
        let elsewhere = || wish(&[bound("other", None)], 0);
        let gap = |limits: SpeechLimits, voice| spoken(&limits, voice).unwrap_err();

        assert_eq!(gap(limits(Some(None), 0), elsewhere()), VoiceGap::NotBound);
        assert_eq!(gap(limits(None, 1), elsewhere()), VoiceGap::NoReferences);
        assert_eq!(gap(limits(Some(None), 1), elsewhere()), VoiceGap::Neither);
        assert_eq!(
            gap(limits(Some(None), 0), wish(&[], 4)),
            VoiceGap::NotBound,
            "it takes no recording"
        );
    }

    #[test]
    fn sounds_that_are_too_short_or_too_long_say_how_long_they_have_to_be() {
        let limits = SpeechLimits {
            reference_lengths: ReferenceLengths {
                shortest: Some(Rational::whole(5)),
                longest: Some(Rational::whole(30)),
                shortest_together: Some(Rational::whole(12)),
            },
            ..limits(Some(None), 2)
        };
        let of = |lengths: &[i64]| VoiceWish {
            references: lengths.iter().map(|&s| Rational::whole(s)).collect(),
            ..wish(&[], 0)
        };
        let why = |lengths: &[i64]| spoken(&limits, of(lengths)).unwrap_err().to_string();

        assert_eq!(
            why(&[20, 4]),
            "one of the Voice's recordings lasts 4 s, and each has to last at least 5 s"
        );
        assert_eq!(
            why(&[6, 5, 30]),
            "the Voice's recordings last 11 s together, and it needs at least 12 s",
            "the third isn't sent"
        );
        assert_eq!(
            why(&[30, 31]),
            "one of the Voice's recordings lasts 31 s, and each may last at most 30 s. A part \
             of it can be chosen"
        );
        for (given, limit, told) in [
            (480_001, 10, ["10.001 s", "10 s"]),
            (239_999, 5, ["4.999 s", "5 s"]),
        ] {
            let (given, limit) = (
                Rational::new(given, 48_000).unwrap(),
                Rational::whole(limit),
            );
            let why = match given > limit {
                true => VoiceGap::ReferenceTooLong {
                    given,
                    longest: limit,
                },
                false => VoiceGap::ReferenceTooShort {
                    given,
                    shortest: limit,
                },
            };
            assert!(why.to_string().contains(told[0]), "{why}");
            assert!(why.to_string().contains(told[1]), "{why}");
        }
        let two = Ok(FittedVoice::References(2));
        assert_eq!(spoken(&limits, of(&[7, 5])), two);
        assert_eq!(spoken(&limits, of(&[7, 5, 1])), two);
        // A voice of its own needs none.
        let own = bound("test", None);
        let bound_too = VoiceWish {
            bindings: vec![own.clone()],
            ..of(&[1])
        };
        assert_eq!(spoken(&limits, bound_too), Ok(FittedVoice::Bound(own)));
    }

    #[test]
    fn once_it_is_settled_no_other_endpoint_speaks_in_another_way() {
        let ours = bound("test", None);
        let (by_id, by_sound) = (limits(Some(None), 0), limits(None, 1));
        let mut voice = wish(std::slice::from_ref(&ours), 3);

        let chosen = spoken(&by_id, voice.clone()).unwrap();
        voice.settle(&chosen);
        assert_eq!(spoken(&by_id, voice.clone()), Ok(chosen));
        assert_eq!(spoken(&by_sound, voice), Err(VoiceGap::OtherVoice));

        let mut voice = wish(&[ours], 3);
        voice.settle(&FittedVoice::References(2));
        let (more, fewer) = (limits(Some(None), 3), limits(None, 1));
        let by = |references| Ok(FittedVoice::References(references));
        assert_eq!(spoken(&more, voice.clone()), by(2), "it never gets a third");
        assert_eq!(spoken(&fewer, voice.clone()), by(1));
        assert_eq!(spoken(&by_id, voice), Err(VoiceGap::OtherVoice));
    }

    #[test]
    fn what_cannot_tell_the_language_has_to_be_told() {
        let limits = SpeechLimits {
            needs_language: true,
            ..SpeechLimits::default()
        };
        let fits = |language: Option<&str>| {
            let language = language.map(str::to_owned);
            let wished = SpeechWish {
                language,
                ..SpeechWish::default()
            };
            limits.fit(&provider("test"), &wished)
        };
        assert_eq!(fits(None), Err(LimitUnmet::LanguageNeeded));
        assert_eq!(fits(Some("fr")), Ok(None));
    }

    #[test]
    fn who_insists_on_word_timings_rules_out_what_gives_none() {
        let fits = |words, wanted| {
            let limits = SpeechLimits {
                words,
                ..SpeechLimits::default()
            };
            let wished = SpeechWish {
                words: wanted,
                ..SpeechWish::default()
            };
            limits.fit(&provider("test"), &wished)
        };
        assert_eq!(fits(false, true), Err(LimitUnmet::Words));
        for (words, wanted) in [(false, false), (true, false), (true, true)] {
            assert_eq!(fits(words, wanted), Ok(None));
        }
    }

    #[test]
    fn a_language_and_a_long_text_rule_out() {
        let limits = SpeechLimits {
            languages: vec!["en".to_owned(), "pt-BR".to_owned()],
            longest_text: Some(10),
            ..limits(None, 1)
        };
        let fits = |language: Option<&str>| {
            let wished = SpeechWish {
                voice: None,
                language: language.map(str::to_owned),
                words: false,
            };
            let fitted = limits.fit(&provider("test"), &wished);
            fitted.map_err(|unmet| unmet.to_string())
        };

        for language in [None, Some("en"), Some("EN-gb"), Some("pt-br"), Some("pt")] {
            assert_eq!(fits(language), Ok(None), "{language:?}");
        }
        for language in ["pt-PT", "de"] {
            let told = format!("it doesn't speak {language}, only en, pt-BR");
            assert_eq!(fits(Some(language)), Err(told));
        }
        let told = "it takes at most 10 characters of text, not 11";
        assert_eq!(limits.take_text(10), Ok(()));
        assert_eq!(limits.take_text(11).unwrap_err().to_string(), told);
        assert_eq!(text_length("wörld"), 5);
    }
}
