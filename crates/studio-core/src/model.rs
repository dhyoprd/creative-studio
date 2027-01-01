//! The project model: what a project is, independent of how it is stored or
//! how clients reach it.

use std::fmt;
use std::num::NonZeroU32;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetId};
use crate::character::{Character, CharacterId};
use crate::cloning::VoiceClone;
use crate::cue::{Cue, CueId};
use crate::error::Error;
use crate::routing::RoutingPolicy;
use crate::sets::{SetItemId, SetItems};
use crate::storyboard::{SceneId, ShotId, Storyboard};
use crate::take::TakeId;
use crate::timeline::{ClipId, Timeline, TrackId};
use crate::voice::{Voice, VoiceId};

/// A project's revision: bumped by every applied mutation (ADR-0008).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    /// The revision of a newly created project.
    pub const INITIAL: Revision = Revision(0);

    pub(crate) fn next(self) -> Revision {
        Revision(self.0 + 1)
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An open project's handle for this engine session. A project gets a new id
/// each time it is opened, so a handle kept past `close_project` is refused
/// instead of reaching whatever is opened next.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The Timeline's fixed frame rate as an exact fraction, in lowest terms,
/// such as 24/1 or 30000/1001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawEditRate", into = "RawEditRate")]
pub struct EditRate {
    num: u32,
    den: u32,
}

impl EditRate {
    /// Frames per `den` seconds. Both parts must be non-zero; the fraction is
    /// reduced, so 48/2 and 24/1 are the same Edit Rate.
    pub fn new(num: u32, den: u32) -> Result<Self, Error> {
        if num == 0 || den == 0 {
            return Err(Error::InvalidArgument {
                reason: format!(
                    "an Edit Rate needs a non-zero numerator and denominator, got {num}/{den}"
                ),
            });
        }
        let divisor = gcd(num, den);
        Ok(Self {
            num: num / divisor,
            den: den / divisor,
        })
    }

    pub fn num(self) -> u32 {
        self.num
    }

    pub fn den(self) -> u32 {
        self.den
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The wire form of [`EditRate`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "EditRate")]
struct RawEditRate {
    #[schemars(range(min = 1))]
    num: u32,
    #[schemars(range(min = 1))]
    den: u32,
}

impl TryFrom<RawEditRate> for EditRate {
    type Error = Error;

    fn try_from(raw: RawEditRate) -> Result<Self, Error> {
        EditRate::new(raw.num, raw.den)
    }
}

impl From<EditRate> for RawEditRate {
    fn from(rate: EditRate) -> Self {
        RawEditRate {
            num: rate.num,
            den: rate.den,
        }
    }
}

/// A frame size the Timeline is delivered in, such as 1080×1920 for vertical
/// 9:16. M1 has one, the primary Format, fixed at project creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawFormat", into = "RawFormat")]
pub struct Format {
    width: u32,
    height: u32,
}

impl Format {
    /// Whether this is the shape of `other` too, as near as anybody sees: what
    /// rounding costs a side makes no other shape.
    pub fn is_about(self, other: Format) -> bool {
        let shape = |size: Format| f64::from(size.width()) / f64::from(size.height());
        (shape(self) / shape(other) - 1.0).abs() < 0.02
    }

    /// Width and height in pixels; both must be non-zero.
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidArgument {
                reason: format!("a Format needs a non-zero size, got {width}x{height}"),
            });
        }
        Ok(Self { width, height })
    }

    pub fn width(self) -> u32 {
        self.width
    }

    pub fn height(self) -> u32 {
        self.height
    }
}

/// The wire form of [`Format`], validated on the way in.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Format")]
struct RawFormat {
    #[schemars(range(min = 1))]
    width: u32,
    #[schemars(range(min = 1))]
    height: u32,
}

impl TryFrom<RawFormat> for Format {
    type Error = Error;

    fn try_from(raw: RawFormat) -> Result<Self, Error> {
        Format::new(raw.width, raw.height)
    }
}

impl From<Format> for RawFormat {
    fn from(format: Format) -> Self {
        RawFormat {
            width: format.width,
            height: format.height,
        }
    }
}

/// How finely a generation is rendered, by the pixels along a picture's
/// shorter side, as vendors name it: 720 is 720p. The picture's shape is its
/// frame size's to say.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Resolution(NonZeroU32);

impl Resolution {
    /// `short_side` pixels, or `None` if that is 0.
    pub fn new(short_side: u32) -> Option<Resolution> {
        NonZeroU32::new(short_side).map(Resolution)
    }

    /// The pixels along the shorter side.
    pub fn short_side(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for Resolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}p", self.0)
    }
}

/// A project's own data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Project {
    pub name: String,
    /// The natural-language source text the production starts from.
    pub script: String,
    pub edit_rate: EditRate,
    pub primary_format: Format,
    pub storyboard: Storyboard,
    /// Its Cues, in order.
    #[serde(default)]
    pub cues: Vec<Cue>,
    /// The project's cast, in the order it was made.
    #[serde(default)]
    pub characters: Vec<Character>,
    /// The project's Voices, in the order they were made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voices: Vec<Voice>,
    /// The clones that were made of its Voices and not removed since, in the
    /// order they were made. Undo changes nothing about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clones: Vec<VoiceClone>,
    /// The imported media, by id.
    pub assets: Vec<Asset>,
    pub timeline: Timeline,
    pub routing_policy: RoutingPolicy,
}

impl Project {
    pub fn asset(&self, asset: AssetId) -> Result<&Asset, Error> {
        let mut assets = self.assets.iter();
        let found = assets.find(|found| found.id == asset);
        found.ok_or(Error::AssetNotFound { asset })
    }

    pub fn cue(&self, cue: CueId) -> Option<&Cue> {
        self.cues.iter().find(|found| found.id == cue)
    }
}

/// Everything a project's writer keeps and its bundle stores: the project
/// clients see, plus the bookkeeping they don't.
#[derive(Debug, Clone)]
pub(crate) struct State {
    pub(crate) project: Project,
    pub(crate) next_ids: NextIds,
}

impl State {
    /// A newly created project's state.
    pub(crate) fn new(project: Project) -> State {
        State {
            project,
            next_ids: NextIds::FIRST,
        }
    }
}

/// The next ids a project hands out. They only grow, and are stored with the
/// project so that they survive closing and reopening it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NextIds {
    pub(crate) scene: SceneId,
    pub(crate) shot: ShotId,
    pub(crate) cue: CueId,
    pub(crate) asset: AssetId,
    pub(crate) take: TakeId,
    pub(crate) track: TrackId,
    pub(crate) clip: ClipId,
    pub(crate) character: CharacterId,
    pub(crate) voice: VoiceId,
    pub(crate) set_item: SetItemId,
}

impl NextIds {
    /// A new project's first ids.
    pub(crate) const FIRST: NextIds = NextIds {
        scene: SceneId(1),
        shot: ShotId(1),
        cue: CueId(1),
        asset: AssetId(1),
        take: TakeId(1),
        track: TrackId(1),
        clip: ClipId(1),
        character: CharacterId(1),
        voice: VoiceId(1),
        set_item: SetItemId(1),
    };

    /// Hands out the next id of what a Location or a Set holds.
    pub(crate) fn set_item(&mut self) -> SetItemId {
        let id = self.set_item;
        self.set_item = SetItemId(id.0 + 1);
        id
    }

    /// Hands out the next Scene id.
    pub(crate) fn scene(&mut self) -> SceneId {
        let id = self.scene;
        self.scene = SceneId(id.0 + 1);
        id
    }

    /// Hands out the next Shot id.
    pub(crate) fn shot(&mut self) -> ShotId {
        let id = self.shot;
        self.shot = ShotId(id.0 + 1);
        id
    }

    /// Hands out the next Cue id.
    pub(crate) fn cue(&mut self) -> CueId {
        let id = self.cue;
        self.cue = CueId(id.0 + 1);
        id
    }

    /// Hands out the next Asset id.
    pub(crate) fn asset(&mut self) -> AssetId {
        let id = self.asset;
        self.asset = AssetId(id.0 + 1);
        id
    }

    /// Hands out the next Take id.
    pub(crate) fn take(&mut self) -> TakeId {
        let id = self.take;
        self.take = TakeId(id.0 + 1);
        id
    }

    /// Hands out the next Track id.
    pub(crate) fn track(&mut self) -> TrackId {
        let id = self.track;
        self.track = TrackId(id.0 + 1);
        id
    }

    /// Hands out the next Clip id.
    pub(crate) fn clip(&mut self) -> ClipId {
        let id = self.clip;
        self.clip = ClipId(id.0 + 1);
        id
    }

    /// Hands out the next Character id.
    pub(crate) fn character(&mut self) -> CharacterId {
        let id = self.character;
        self.character = CharacterId(id.0 + 1);
        id
    }

    /// Hands out the next Voice id.
    pub(crate) fn voice(&mut self) -> VoiceId {
        let id = self.voice;
        self.voice = VoiceId(id.0 + 1);
        id
    }

    /// These ids, raised where needed past every id `project` uses.
    pub(crate) fn past(self, project: &Project) -> NextIds {
        let past = |next: u64, used: u64| next.max(used + 1);
        let storyboard = &project.storyboard;
        let scene = storyboard
            .scenes
            .iter()
            .map(|s| s.id.0)
            .fold(self.scene.0, past);
        let shot = storyboard.shots().map(|s| s.id.0).fold(self.shot.0, past);
        let cue = project.cues.iter().map(|c| c.id.0).fold(self.cue.0, past);
        let takes = project.takes().map(|(_, take)| take.id.0);
        let take = takes.fold(self.take.0, past);
        let asset = project
            .assets
            .iter()
            .map(|a| a.id.0)
            .fold(self.asset.0, past);
        let timeline = &project.timeline;
        let track = timeline
            .tracks
            .iter()
            .map(|t| t.id.0)
            .fold(self.track.0, past);
        let clip = timeline.clips().map(|c| c.id.0).fold(self.clip.0, past);
        let character = project
            .characters
            .iter()
            .map(|c| c.id.0)
            .fold(self.character.0, past);
        let voices = project.voices.iter().map(|voice| voice.id.0);
        let locations = storyboard.scenes.iter().map(|scene| &scene.location.items);
        let held = locations.chain(storyboard.shots().map(|shot| &shot.set.items));
        // One that is only hidden was there once.
        let hidden = storyboard
            .shots()
            .flat_map(|shot| shot.set.hidden.iter().copied());
        let set_items = held.flat_map(SetItems::ids).chain(hidden);
        NextIds {
            set_item: SetItemId(set_items.map(|item| item.0).fold(self.set_item.0, past)),
            scene: SceneId(scene),
            shot: ShotId(shot),
            cue: CueId(cue),
            asset: AssetId(asset),
            take: TakeId(take),
            track: TrackId(track),
            clip: ClipId(clip),
            character: CharacterId(character),
            voice: VoiceId(voices.fold(self.voice.0, past)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_rate_is_kept_in_lowest_terms() {
        assert_eq!(EditRate::new(48, 2).unwrap(), EditRate::new(24, 1).unwrap());
        let ntsc = EditRate::new(30000, 1001).unwrap();
        assert_eq!((ntsc.num(), ntsc.den()), (30000, 1001));
    }

    #[test]
    fn zero_rates_and_sizes_are_invalid() {
        assert!(EditRate::new(0, 1).is_err());
        assert!(EditRate::new(24, 0).is_err());
        assert!(Format::new(0, 1920).is_err());
        assert!(Format::new(1080, 0).is_err());
    }

    #[test]
    fn invalid_values_are_refused_on_the_wire_too() {
        let rate: Result<EditRate, _> = serde_json::from_str(r#"{"num":24,"den":0}"#);
        let format: Result<Format, _> = serde_json::from_str(r#"{"width":0,"height":1}"#);
        assert!(rate.is_err());
        assert!(format.is_err());
    }

    #[test]
    fn ids_past_a_project_skip_every_id_it_uses() {
        use crate::blobs::BlobHash;
        use crate::media::{ImageSpec, MediaSpec};
        use crate::mixing::ClipSound;
        use crate::storyboard::{Scene, Shot};
        use crate::take::Take;
        use crate::time::Rational;
        use crate::timeline::{Clip, ClipSource, Track, TrackKind};

        let mut scene = Scene::new(SceneId(1), "Cold open".into());
        scene.shots = vec![
            Shot::new(ShotId(1), "a".into()),
            Shot::new(ShotId(2), "b".into()),
        ];
        scene.shots[1].set.hidden.insert(SetItemId(11));
        let mut narration = Cue::new(CueId(4), "Narration".into());
        narration.takes = vec![Take {
            id: TakeId(8),
            compiled_at: Revision(1),
            outputs: Vec::new(),
            fallbacks: Vec::new(),
            characters: Vec::new(),
        }];
        let project = Project {
            clones: Vec::new(),
            voices: vec![Voice {
                id: VoiceId(2),
                name: "Mara".into(),
                description: None,
                references: Vec::new(),
                bindings: Vec::new(),
            }],
            characters: vec![Character {
                voice: None,
                id: CharacterId(3),
                name: "Ana".into(),
                references: Vec::new(),
            }],
            name: "Pilot".into(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard: Storyboard {
                scenes: vec![scene],
                unplaced: vec![Shot::new(ShotId(3), "c".into())],
            },
            cues: vec![narration],
            assets: vec![Asset {
                correction: Default::default(),
                id: AssetId(5),
                name: "still.png".into(),
                blob: BlobHash::of(b"png"),
                spec: MediaSpec::Image(ImageSpec {
                    width: 1,
                    height: 1,
                    codec: "png".into(),
                }),
                user_media: true,
                made_with: Vec::new(),
            }],
            timeline: Timeline {
                tracks: vec![Track {
                    id: TrackId(4),
                    kind: TrackKind::Video,
                    clips: vec![Clip {
                        id: ClipId(6),
                        source: ClipSource::Asset { asset: AssetId(5) },
                        start: Rational::ZERO,
                        in_point: Rational::ZERO,
                        out_point: Rational::whole(1),
                        sound: ClipSound::default(),
                        linked: None,
                    }],
                }],
            },
            routing_policy: RoutingPolicy::default(),
        };
        let ahead = NextIds {
            voice: VoiceId(6),
            scene: SceneId(7),
            shot: ShotId(9),
            cue: CueId(6),
            asset: AssetId(8),
            take: TakeId(12),
            track: TrackId(9),
            clip: ClipId(2),
            character: CharacterId(5),
            set_item: SetItemId(13),
        };

        assert_eq!(
            NextIds::FIRST.past(&project),
            NextIds {
                voice: VoiceId(3),
                scene: SceneId(2),
                shot: ShotId(4),
                cue: CueId(5),
                asset: AssetId(6),
                take: TakeId(9),
                track: TrackId(5),
                clip: ClipId(7),
                character: CharacterId(4),
                set_item: SetItemId(12),
            }
        );
        assert_eq!(
            ahead.past(&project),
            NextIds {
                clip: ClipId(7),
                ..ahead
            }
        );
    }
}
