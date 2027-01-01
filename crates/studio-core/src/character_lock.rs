//! The Character Lock at compile (ADR-0022): the Characters a Node asks for,
//! what an Endpoint takes of them, and which images it is then sent. The lock
//! is those images alone.

use std::collections::BTreeSet;
use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::AssetId;
use crate::character::{CharacterId, CharacterReference, Crop};
use crate::compile::{CompileWarning, ExecutionDag};
use crate::exec::MediaRef;
use crate::fallback::Fallbacks;
use crate::fitting::{Aspect, LimitUnmet};
use crate::graph::NodeId;

/// What an Endpoint takes of Characters. The default is nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct CharacterLimits {
    /// The most Characters it takes at once.
    pub most: u32,
    /// The most images it takes of each.
    pub images_each: u32,
    /// The most images it takes of all of them together.
    pub images: u32,
    /// The fewest images it needs of each: 2 if it wants to see a Character
    /// from more than one side.
    pub fewest_each: u32,
    /// How wide and how high, in pixels, an image has to be at least. 0 if
    /// any will do.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub least_side: u32,
    /// The longest shape an image may have, across or down. Any without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longest: Option<Aspect>,
    /// Whether it makes nothing without a Character.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needed: bool,
}

fn is_zero(pixels: &u32) -> bool {
    *pixels == 0
}

/// A part of a request that not every other goes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestPart {
    /// The image a video starts on.
    FirstImage,
    /// A camera that moves.
    Camera,
    /// The reference images of Characters.
    Characters,
    /// The Control Maps that steer the layout.
    ControlMaps,
    /// Sound that drives a video while it is generated.
    DrivingAudio,
}

impl fmt::Display for RequestPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RequestPart::FirstImage => "a first image",
            RequestPart::Camera => "a camera",
            RequestPart::Characters => "Characters",
            RequestPart::ControlMaps => "Control Maps",
            RequestPart::DrivingAudio => "driving audio",
        })
    }
}

/// A Character that a Node asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterWish {
    pub character: CharacterId,
    pub name: String,
    /// How many images there are of it. `None` if that isn't known, because
    /// something is wrong with it.
    pub images: Option<u32>,
    /// How wide and high each of them is, in order, cut as it is sent.
    pub sizes: Vec<(u32, u32)>,
}

impl CharacterLimits {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == CharacterLimits::default()
    }

    /// The most Characters that can each be shown well enough.
    fn most_shown(&self) -> u32 {
        self.most.min(self.images / self.fewest_each.max(1))
    }

    /// How many images of each of `wished` are sent, in order, or why this
    /// Endpoint can't take them. Those of one Character are its first ones.
    /// If there is no room for all, every Character's first image goes before
    /// any one's second, and so on.
    pub(crate) fn fit(&self, wished: &[CharacterWish]) -> Result<Vec<u32>, LimitUnmet> {
        let asked = count(wished.len());
        if asked == 0 && self.needed {
            return Err(LimitUnmet::CharacterNeeded);
        }
        let most = self.most_shown();
        if asked > most {
            return Err(LimitUnmet::Characters { asked, most });
        }
        let fewest = self.fewest_each;
        let too_few = |wish: &&CharacterWish| wish.images.is_some_and(|images| images < fewest);
        if let Some(wish) = wished.iter().find(too_few) {
            return Err(LimitUnmet::CharacterImages {
                character: wish.character,
                name: wish.name.clone(),
                given: wish.images.unwrap_or_default(),
                fewest,
            });
        }
        let mut sent = vec![0; wished.len()];
        let mut room = self.images;
        for shown in 0..self.images_each {
            let mut added = false;
            for (sent, wish) in sent.iter_mut().zip(wished) {
                if room > 0 && wish.images.is_some_and(|images| images > shown) {
                    *sent += 1;
                    room -= 1;
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        for (wish, &sent) in wished.iter().zip(&sent) {
            for &size in wish.sizes.iter().take(sent as usize) {
                self.check_image(wish, size)?;
            }
        }
        Ok(sent)
    }

    /// Why an image this wide and high of the Character of `wish` can't be
    /// sent, if it can't.
    fn check_image(&self, wish: &CharacterWish, size: (u32, u32)) -> Result<(), LimitUnmet> {
        let (character, name) = (wish.character, wish.name.clone());
        let (short, long) = (size.0.min(size.1), size.0.max(size.1));
        if short < self.least_side {
            return Err(LimitUnmet::CharacterImageSize {
                character,
                name,
                size,
                least: self.least_side,
            });
        }
        let is_longer = |longest: &Aspect| {
            let (across, down) = (longest.width(), longest.height());
            let (most, least) = (across.max(down), across.min(down));
            u64::from(long) * u64::from(least) > u64::from(short) * u64::from(most)
        };
        if let Some(longest) = self.longest.filter(is_longer) {
            return Err(LimitUnmet::CharacterImageShape {
                character,
                name,
                size,
                longest,
            });
        }
        Ok(())
    }
}

/// A warning for each of `wished` of which not every image is `sent`.
pub(crate) fn left_out(wished: &[CharacterWish], sent: &[u32]) -> Vec<CompileWarning> {
    let each = wished.iter().zip(sent);
    let short = each.filter_map(|(wish, &sent)| {
        let left_out = wish.images?.checked_sub(sent)?;
        (left_out > 0).then(|| CompileWarning::ReferencesLeftOut {
            character: wish.character,
            name: wish.name.clone(),
            sent,
            left_out,
        })
    });
    short.collect()
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

/// A Character of a Node as compile resolved it, with what the Node's
/// Endpoint is sent of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagCharacter {
    pub character: CharacterId,
    /// Its name as of compile, which the Endpoint is told.
    pub name: String,
    /// The references that are sent, in order. The first is the main view.
    pub sent: Vec<DagReference>,
    /// Those the Endpoint has no room for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<DagReference>,
}

/// A reference of a [`DagCharacter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DagReference {
    pub asset: AssetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    /// The media of the Asset.
    pub media: MediaRef,
}

impl DagReference {
    fn reference(&self) -> CharacterReference {
        CharacterReference {
            asset: self.asset,
            crop: self.crop,
        }
    }
}

impl DagCharacter {
    pub(crate) fn wish(&self) -> CharacterWish {
        // One that compiles has some.
        let images = count(self.sent.len() + self.left_out.len());
        let all = self.sent.iter().chain(&self.left_out);
        let sizes = all.filter_map(|image| match image.crop {
            Some(crop) => Some((crop.width, crop.height)),
            None => image.media.spec.size(),
        });
        CharacterWish {
            character: self.character,
            name: self.name.clone(),
            images: (images > 0).then_some(images),
            sizes: sizes.collect(),
        }
    }

    /// Moves references between those sent and those left out, so that the
    /// first `sent` of them all are sent.
    fn send_first(&mut self, sent: u32) {
        self.sent.append(&mut self.left_out);
        let sent = usize::try_from(sent).unwrap_or(usize::MAX);
        self.left_out = self.sent.split_off(sent.min(self.sent.len()));
    }
}

/// A Character that a Take was made with: what one of the Nodes behind its
/// media showed of it. One that several Nodes showed has a record for each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeCharacter {
    pub node: NodeId,
    pub character: CharacterId,
    /// Its name then, which the Endpoint was told.
    pub name: String,
    /// The references whose images the Endpoint that made it was sent, in
    /// order, with their crops as they were then.
    pub sent: Vec<CharacterReference>,
}

/// The Characters behind the media of the Output Nodes of `dag`, in its
/// order. What a Node was made by, now or when its result was cached, is in
/// the `fallbacks` behind that media: it may have been sent fewer images than
/// `dag` says.
pub(crate) fn behind(dag: &ExecutionDag, fallbacks: &Fallbacks) -> Vec<TakeCharacter> {
    // Every Node comes after those that feed it.
    let mut feeding = BTreeSet::new();
    for node in dag.nodes.iter().rev() {
        if node.output || feeding.contains(&node.id) {
            feeding.extend(node.inputs.iter().map(|input| input.from.node));
            feeding.insert(node.id);
        }
    }
    let nodes = dag.nodes.iter().filter(|node| feeding.contains(&node.id));
    let shown = nodes.flat_map(|node| {
        let fallback = fallbacks.get(&node.key);
        let fewer = fallback.and_then(|fallback| fallback.references.as_ref());
        node.characters.iter().enumerate().map(move |(i, shown)| {
            let sent = fewer.and_then(|fewer| fewer.get(i));
            let sent = sent.map_or(shown.sent.len(), |&sent| sent as usize);
            TakeCharacter {
                node: node.id,
                character: shown.character,
                name: shown.name.clone(),
                sent: (shown.sent.iter().take(sent).map(DagReference::reference)).collect(),
            }
        })
    });
    shown.collect()
}

/// Has each of `characters` send as many of its references as `sent` says.
pub(crate) fn send(characters: &mut [DagCharacter], sent: &[u32]) {
    for (character, &sent) in characters.iter_mut().zip(sent) {
        character.send_first(sent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wished(images: &[u32]) -> Vec<CharacterWish> {
        let wish = |(index, &images): (usize, &u32)| CharacterWish {
            character: CharacterId(index as u64 + 1),
            name: format!("C{}", index + 1),
            images: Some(images),
            sizes: vec![(400, 300); images as usize],
        };
        images.iter().enumerate().map(wish).collect()
    }

    const TWO_BY_THREE: CharacterLimits = CharacterLimits {
        most: 2,
        images_each: 3,
        images: 4,
        fewest_each: 1,
        least_side: 0,
        longest: None,
        needed: false,
    };

    #[test]
    fn every_main_view_goes_before_anyones_second_image() {
        for (images, sent) in [
            (&[][..], &[][..]),
            (&[1], &[1]),
            (&[9], &[3]),
            (&[2, 2], &[2, 2]),
            (&[3, 3], &[2, 2]),
            (&[3, 1], &[3, 1]),
            (&[1, 9], &[1, 3]),
        ] {
            assert_eq!(TWO_BY_THREE.fit(&wished(images)).unwrap(), sent);
        }
    }

    /// Only what is sent counts: the third is left out.
    #[test]
    fn an_image_that_is_too_small_is_refused_if_it_would_be_sent() {
        let limits = |least_side| CharacterLimits {
            images_each: 2,
            least_side,
            ..TWO_BY_THREE
        };
        let mut wished = wished(&[3]);
        wished[0].sizes = vec![(400, 300), (301, 900), (10, 10)];

        assert_eq!(limits(300).fit(&wished).unwrap(), [2]);
        let refused = limits(302).fit(&wished).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "it takes images of 302x302 pixels at least, and one of C1 is 400x300"
        );
        let longest = Aspect::new(5, 2);
        let limits = CharacterLimits {
            longest,
            ..limits(300)
        };
        let refused = limits.fit(&wished).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "it takes images of 5:2 at the longest, and one of C1 is 301x900"
        );
        wished[0].sizes[1] = (300, 750);
        assert_eq!(limits.fit(&wished).unwrap(), [2]);
    }

    #[test]
    fn what_is_left_out_is_said_for_each_character() {
        let wished = wished(&[3, 1]);

        let warnings = left_out(&wished, &[1, 1]);

        let short = CompileWarning::ReferencesLeftOut {
            character: CharacterId(1),
            name: "C1".to_owned(),
            sent: 1,
            left_out: 2,
        };
        assert_eq!(warnings, [short]);
    }

    #[test]
    fn an_endpoint_that_cannot_take_them_or_needs_more_says_so() {
        let views = CharacterLimits {
            fewest_each: 2,
            needed: true,
            ..TWO_BY_THREE
        };
        let nothing = CharacterLimits::default();
        let characters = |asked, most| LimitUnmet::Characters { asked, most };
        for (limits, images, unmet) in [
            (nothing, &[1][..], characters(1, 0)),
            (TWO_BY_THREE, &[1, 1, 1], characters(3, 2)),
            (views, &[], LimitUnmet::CharacterNeeded),
            // Three images are room for one Character with two of them.
            (
                CharacterLimits { images: 3, ..views },
                &[2, 2],
                characters(2, 1),
            ),
            (
                views,
                &[2, 1],
                LimitUnmet::CharacterImages {
                    character: CharacterId(2),
                    name: "C2".to_owned(),
                    given: 1,
                    fewest: 2,
                },
            ),
        ] {
            assert_eq!(limits.fit(&wished(images)), Err(unmet), "{limits:?}");
        }
        assert_eq!(nothing.fit(&[]), Ok(Vec::new()));
    }

    #[test]
    fn a_character_with_something_wrong_rules_no_endpoint_out() {
        let views = CharacterLimits {
            fewest_each: 2,
            ..TWO_BY_THREE
        };
        let mut wished = wished(&[2, 2]);
        wished[0].images = None;

        assert_eq!(views.fit(&wished).unwrap(), [0, 2]);
        assert!(left_out(&wished, &[0, 2]).is_empty());
    }
}
