//! Speaking at compile (ADR-0027): whose Voice a Node speaks in, how an
//! Endpoint takes one, and what it is then told of it. A Voice reaches an
//! Endpoint as one of its Provider's own voices, which the Voice is bound to,
//! or as the sounds of it to go by.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::blobs::BlobHash;
use crate::character::CharacterId;
use crate::compile::{CompileWarning, LANGUAGE_PARAM, WORDS_PARAM};
use crate::exec::MediaRef;
use crate::fitting::LimitUnmet;
use crate::graph::ParamValue;
use crate::providers::ProviderId;
use crate::time::TimeRange;
use crate::voice::{ProviderVoice, VoiceId};

/// Who speaks: a Voice, or whichever one a Character has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceChoice {
    Voice(VoiceId),
    /// It speaks in the Voice it has at compile, so giving it another reaches
    /// every line of it.
    Character(CharacterId),
}

/// What an Endpoint that speaks takes. The default is no Voice at all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SpeechLimits {
    /// The set of its Provider's voices that it speaks in, for a Voice that is
    /// bound to one of them. `None` if it has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_voices: Option<VoiceSet>,
    /// The most sounds of a Voice that it takes to go by. 0 if it takes none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub references: u32,
    /// The languages it speaks, each a tag such as `en` or `pt-BR`. Empty if
    /// it doesn't say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    /// The longest text it takes, in characters. Any without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest_text: Option<u32>,
    /// Whether it says when each word is said, every time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub words: bool,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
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
    /// How many sounds there are of it.
    pub references: u32,
    /// Whether `bindings` and `references` are what an Endpoint was already
    /// chosen by, and not all there is: another may only speak in the same.
    pub settled: bool,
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema,
)]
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
    /// The Voice was already settled to be told in a way that it doesn't
    /// take. It may be able to speak in it, but it wouldn't sound the same.
    #[error("it would speak in another voice than the one chosen")]
    OtherVoice,
}

impl VoiceWish {
    /// Leaves of this only what the Endpoint chosen speaks by. That is what
    /// the cache key covers, so another Endpoint may use nothing else.
    pub(crate) fn settle(&mut self, chosen: &FittedVoice) {
        self.settled = true;
        (self.bindings, self.references) = match chosen {
            FittedVoice::Bound(voice) => (vec![voice.clone()], 0),
            FittedVoice::References(sent) => (Vec::new(), *sent),
        };
    }
}

impl SpeechLimits {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == SpeechLimits::default()
    }

    /// How an Endpoint of `provider` with these limits would speak as `wished`
    /// a text of this many characters, where that is known, or why it can't. A
    /// voice of its own goes before the sounds of one. `None` if the wish has
    /// no Voice.
    pub(crate) fn fit(
        &self,
        provider: &ProviderId,
        wished: &SpeechWish,
        text_length: Option<u32>,
    ) -> Result<Option<FittedVoice>, LimitUnmet> {
        let voice = wished.voice.as_ref();
        let voice = voice
            .map(|wish| self.speak_in(provider, wish))
            .transpose()?;
        if let Some(asked) = &wished.language
            && !self.speaks(asked)
        {
            return Err(LimitUnmet::Language {
                asked: asked.clone(),
                offered: self.languages.clone(),
            });
        }
        if wished.words && !self.words {
            return Err(LimitUnmet::Words);
        }
        text_length.map_or(Ok(()), |given| self.take_text(given))?;
        Ok(voice)
    }

    /// Whether a text of `given` characters isn't too long for it.
    pub fn take_text(&self, given: u32) -> Result<(), LimitUnmet> {
        match self.longest_text {
            Some(most) if given > most => Err(LimitUnmet::TextLength { given, most }),
            _ => Ok(()),
        }
    }

    fn speak_in(&self, provider: &ProviderId, wish: &VoiceWish) -> Result<FittedVoice, LimitUnmet> {
        let own = self.own_voices.as_ref().and_then(|set| {
            let mut bindings = wish.bindings.iter();
            bindings.find(|bound| bound.provider == *provider && bound.set == set.name)
        });
        if let Some(bound) = own {
            return Ok(FittedVoice::Bound(bound.clone()));
        }
        let sent = wish.references.min(self.references);
        if sent > 0 {
            return Ok(FittedVoice::References(sent));
        }
        Err(LimitUnmet::Voice {
            voice: wish.voice,
            name: wish.name.clone(),
            why: match (&self.own_voices, self.references) {
                _ if wish.settled => VoiceGap::OtherVoice,
                (Some(_), 0) => VoiceGap::NotBound,
                (Some(_), _) => VoiceGap::Neither,
                (None, _) => VoiceGap::NoReferences,
            },
        })
    }

    /// Whether it says it speaks `asked`, or one of which that is a kind or
    /// the other way around: `pt` and `pt-BR` go together, and `pt-BR` and
    /// `pt-PT` don't.
    fn speaks(&self, asked: &str) -> bool {
        let is_it = |offered: &String| {
            let mut parts = offered.split('-').zip(asked.split('-'));
            parts.all(|(offered, asked)| offered.eq_ignore_ascii_case(asked))
        };
        self.languages.is_empty() || self.languages.iter().any(is_it)
    }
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
    u32::try_from(text.chars().count()).unwrap_or(u32::MAX)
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
    /// to a voice of `bindings`.
    fn warnings(&self, bindings: &[ProviderVoice]) -> Vec<CompileWarning> {
        let ToldVoice::References { sent, left_out } = &self.told else {
            return Vec::new();
        };
        let (voice, name) = (self.voice, &self.name);
        let unlike = (!bindings.is_empty()).then(|| CompileWarning::VoiceNotAsBound {
            voice,
            name: name.clone(),
        });
        let count = |of: &[DagVoiceReference]| u32::try_from(of.len()).unwrap_or(u32::MAX);
        let short = (!left_out.is_empty()).then(|| CompileWarning::VoiceReferencesLeftOut {
            voice,
            name: name.clone(),
            sent: count(sent),
            left_out: count(left_out),
        });
        unlike.into_iter().chain(short).collect()
    }

    /// Has it told as `fitted` to another Endpoint, which takes it in the same
    /// way: by the same voice, or by no more of its sounds.
    pub(crate) fn tell(&mut self, fitted: &FittedVoice) {
        if let (ToldVoice::References { sent, left_out }, FittedVoice::References(most)) =
            (&mut self.told, fitted)
        {
            let most = usize::try_from(*most).unwrap_or(usize::MAX);
            let mut rest = sent.split_off(most.min(sent.len()));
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
    pub(crate) references: Vec<DagVoiceReference>,
}

impl VoiceOnOffer {
    pub(crate) fn wish(&self) -> VoiceWish {
        VoiceWish {
            voice: self.voice,
            name: self.name.clone(),
            bindings: self.bindings.clone(),
            references: u32::try_from(self.references.len()).unwrap_or(u32::MAX),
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
        let warnings = voice.warnings(&self.bindings);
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

    fn wish(bindings: &[ProviderVoice], references: u32) -> VoiceWish {
        VoiceWish {
            voice: VoiceId(1),
            name: "Mara".to_owned(),
            bindings: bindings.to_vec(),
            references,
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
        match limits.fit(&provider("test"), &wished, None) {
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
            limits.fit(&provider("test"), &wished, None)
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
        let fits = |language: Option<&str>, text_length| {
            let wished = SpeechWish {
                voice: None,
                language: language.map(str::to_owned),
                words: false,
            };
            let fitted = limits.fit(&provider("test"), &wished, text_length);
            fitted.map_err(|unmet| unmet.to_string())
        };

        for language in [None, Some("en"), Some("EN-gb"), Some("pt-br"), Some("pt")] {
            assert_eq!(fits(language, Some(10)), Ok(None), "{language:?}");
        }
        for language in ["pt-PT", "de"] {
            let told = format!("it doesn't speak {language}, only en, pt-BR");
            assert_eq!(fits(Some(language), None), Err(told));
        }
        let told = "it takes at most 10 characters of text, not 11";
        assert_eq!(fits(None, Some(11)), Err(told.to_owned()));
        assert_eq!(text_length("wörld"), 5);
    }
}
