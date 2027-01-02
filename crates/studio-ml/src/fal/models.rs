//! The Models this build offers on fal. Each is one entry of [`MODELS`]: what
//! its Endpoint is, and how a request becomes the input fal documents for it.

use std::borrow::Cow;
use std::ops::RangeInclusive;

use serde_json::{Value, json};
use studio_core::{
    Aspect, CameraForm, Capability, CharacterLimits, ControlKind, ControlLimits, Date,
    DrivingAudio, Durations, EndpointDescriptor, EndpointId, Format, FrameCounts, JobRequest,
    Limits, MediaKind, MediaSpec, Millionths, ModelId, MoveDirection, OutputRights, PictureLimits,
    Price, PriceUnit, ProviderError, Rational, ReferenceLengths, Resolution, ResolutionPrice,
    ShapeRange, SideRange, SpeechLimits, StrengthRange, UsageTerms, Usd, VoiceSource,
};

use super::steady::Steady;
use super::storage::{MAP_TERMS, MEDIA_TERMS, SOUND_TERMS, SPOKEN_TERMS, VIDEO_TERMS};
use super::{OUTPUTS, Output, three_d};
use crate::{FAL, camera, characters};

/// One Model on fal.
pub(super) struct Model {
    /// Its Endpoint. The id is fal's own, which is also where to submit.
    pub endpoint: fn() -> EndpointDescriptor,
    /// The input that asks for `request`, but for its media, or why the Model
    /// can't take it.
    pub input: fn(&JobRequest) -> Result<Value, ProviderError>,
    /// What it works from.
    pub takes: Takes,
    /// Whether the units fal says it billed are certainly those of the
    /// Endpoint's price, at one price for all of them. If not, what a Job
    /// cost isn't reported, and it counts as what it was estimated to cost.
    pub bills_by_price: bool,
    /// What fal lists as its base price, by which a later one is read.
    pub listed: Listed,
    /// Where it says what it made.
    pub outputs: &'static [Output],
}

impl Model {
    /// fal's own name for it.
    pub fn id(&self) -> String {
        (self.endpoint)().id.0
    }
}

/// The "base price per billing unit" of a Model, which its own page has in its
/// data and `v1/models/pricing` answers with. It needn't be a price that a Job
/// here is billed: Veo's is the one with sound.
pub(super) struct Listed {
    pub amount: Usd,
    /// In fal's words.
    pub unit: &'static str,
}

const fn listed(nanos: u64, unit: &'static str) -> Listed {
    Listed {
        amount: Usd::from_nanos(nanos),
        unit,
    }
}

/// What a Model works from, and how it takes it.
pub(super) enum Takes {
    /// What its input says, and no media.
    Words,
    Picture {
        /// The field of its input that takes the link to it.
        field: &'static str,
        /// The largest one, in bytes, if fal says.
        largest: Option<u64>,
    },
    /// All the media of a request: pictures as they are, sounds as
    /// [`super::sound`] sends them, and of a video a copy as [`super::steady`]
    /// makes it.
    Several {
        /// Writes the links to them, in the order of [`JobRequest::inputs`],
        /// into its input.
        place: fn(&JobRequest, Vec<String>, &mut Value),
        largest: Largest,
    },
    /// A video to make the depth map of, as [`super::depth`] does.
    VideoToMap {
        /// The field of its input that takes the link to it.
        field: &'static str,
        /// The most Frames it maps.
        frames: u64,
    },
}

/// The largest files that a Model takes, in bytes, where fal says.
#[derive(Clone, Copy)]
pub(super) struct Largest {
    pub picture: Option<u64>,
    pub sound: Option<u64>,
}

impl Largest {
    const NONE: Largest = Largest {
        picture: None,
        sound: None,
    };
}

pub(super) const MODELS: &[Model] = &[
    Model {
        endpoint: z_image_turbo,
        input: z_image_turbo_input,
        takes: Takes::Words,
        // <https://fal.ai/pricing.md>: "$0.005 per megapixels".
        bills_by_price: true,
        listed: listed(5_000_000, "megapixels"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: seedream,
        input: seedream_input,
        takes: Takes::Words,
        // One picture is one unit.
        bills_by_price: true,
        listed: listed(40_000_000, "images"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: veo_lite_from_text,
        input: veo_lite_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: veo_lite_from_image,
        input: veo_lite_input,
        takes: Takes::Picture {
            field: "image_url",
            // "Input images up to 8MB in size", at the strictest.
            largest: Some(8_000_000),
        },
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: grok_lite,
        input: grok_lite_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(10_000_000, "units"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: wan_from_text,
        input: wan_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: wan_from_image,
        input: wan_input,
        takes: Takes::Picture {
            field: "start_image_url",
            largest: None,
        },
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: seedream_edit,
        input: seedream_edit_input,
        takes: Takes::Several {
            place: |_, links, input| input["image_urls"] = links.into(),
            largest: Largest::NONE,
        },
        bills_by_price: true,
        listed: listed(40_000_000, "images"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: kling,
        input: kling_input,
        takes: Takes::Several {
            place: place_elements,
            largest: Largest {
                picture: Some(KLING_LARGEST),
                sound: None,
            },
        },
        bills_by_price: false,
        listed: listed(157_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: kling_flash,
        input: kling_flash_input,
        takes: Takes::Several {
            place: place_elements,
            largest: Largest {
                picture: Some(KLING_LARGEST),
                sound: None,
            },
        },
        bills_by_price: false,
        listed: listed(94_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: wan_from_references,
        input: wan_from_references_input,
        takes: Takes::Several {
            place: |_, links, input| input["reference_image_urls"] = links.into(),
            largest: Largest::NONE,
        },
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: h3_camera,
        input: h3_camera_input,
        takes: Takes::Picture {
            field: "image_url",
            largest: None,
        },
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: z_image_controlled,
        input: z_image_controlled_input,
        takes: Takes::Picture {
            field: "image_url",
            largest: None,
        },
        bills_by_price: true,
        listed: listed(6_500_000, "megapixels"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: ltx,
        input: ltx_input,
        takes: Takes::Several {
            place: |request, links, input| {
                let mut links = links.into_iter();
                if let JobRequest::ImageToVideo { .. } = request {
                    input["image_url"] = links.next().into();
                }
                input["video_url"] = links.next().into();
            },
            largest: Largest::NONE,
        },
        bills_by_price: true,
        listed: listed(1_205_000, "megapixels"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: video_depth,
        input: video_depth_input,
        takes: Takes::VideoToMap {
            field: "video_url",
            frames: VIDEO_DEPTH_FRAMES,
        },
        // Nobody says what fal makes of a part of a second.
        bills_by_price: false,
        listed: listed(40_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: chatterbox,
        input: chatterbox_input,
        takes: BY_ONE_SOUND,
        bills_by_price: true,
        listed: listed(25_000_000, "1000 characters"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: chatterbox_turbo,
        input: chatterbox_input,
        takes: BY_ONE_SOUND,
        bills_by_price: true,
        listed: listed(20_000_000, "1000 characters"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: stable_audio,
        input: stable_audio_input,
        takes: Takes::Words,
        bills_by_price: true,
        listed: listed(200_000_000, "audios"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: mirelo,
        input: mirelo_input,
        takes: Takes::Several {
            place: |_, links, input| input["video_url"] = links.into_iter().next().into(),
            largest: Largest::NONE,
        },
        // Nobody says what fal makes of a part of a second.
        bills_by_price: false,
        listed: listed(20_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: sync_3,
        input: lip_sync_input,
        takes: VIDEO_AND_SOUND,
        // Nobody says what fal makes of a part of a minute.
        bills_by_price: false,
        listed: listed(8_000_000_000, "minutes"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: lipsync_2,
        input: lipsync_2_input,
        takes: VIDEO_AND_SOUND,
        bills_by_price: false,
        listed: listed(3_000_000_000, "minutes"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: omnihuman_2,
        input: omnihuman_2_input,
        takes: Takes::Several {
            place: place_picture_and_sound,
            // "Max size: 30 MB", and of the sound "15 MB", at the strictest.
            largest: Largest {
                picture: Some(30_000_000),
                sound: Some(15_000_000),
            },
        },
        bills_by_price: true,
        listed: listed(105_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: omnihuman_1_5,
        input: omnihuman_1_5_input,
        takes: Takes::Several {
            place: place_picture_and_sound,
            largest: Largest::NONE,
        },
        bills_by_price: true,
        listed: listed(160_000_000, "seconds"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: ltx_driven,
        input: ltx_driven_input,
        takes: Takes::Several {
            place: place_picture_and_sound,
            largest: Largest::NONE,
        },
        bills_by_price: true,
        listed: listed(1_205_000, "megapixels"),
        outputs: &OUTPUTS,
    },
    Model {
        endpoint: three_d::trellis_2,
        input: three_d::trellis_2_input,
        takes: OF_ONE_VIEW,
        // Six units of these are one of its meshes.
        bills_by_price: false,
        listed: listed(50_000_000, "units"),
        outputs: &three_d::TRELLIS_MESH,
    },
    Model {
        endpoint: three_d::tripo,
        input: three_d::tripo_input,
        takes: OF_ONE_VIEW,
        bills_by_price: false,
        listed: listed(10_000_000, "credits"),
        outputs: &three_d::TRIPO_MESH,
    },
    Model {
        endpoint: three_d::rodin,
        input: three_d::rodin_input,
        takes: Takes::Several {
            place: three_d::place_all,
            largest: Largest::NONE,
        },
        bills_by_price: true,
        listed: listed(400_000_000, "generations"),
        outputs: &three_d::MESH,
    },
    Model {
        endpoint: three_d::seed3d,
        input: three_d::seed3d_input,
        takes: Takes::Several {
            place: three_d::place_by_name,
            largest: Largest {
                picture: Some(three_d::SEED3D_PICTURE),
                sound: None,
            },
        },
        bills_by_price: false,
        listed: listed(12_000_000, "1000 tokens"),
        outputs: &three_d::MESH,
    },
    Model {
        endpoint: three_d::idol,
        input: three_d::idol_input,
        takes: OF_ONE_VIEW,
        bills_by_price: true,
        listed: listed(100_000_000, "generations"),
        outputs: &three_d::IDOL_SPLAT,
    },
];

/// Of a thing that is made in 3D from its front alone.
const OF_ONE_VIEW: Takes = Takes::Several {
    place: three_d::place_front,
    largest: Largest::NONE,
};

/// Of somebody whose lips are to move, and what to.
const VIDEO_AND_SOUND: Takes = Takes::Several {
    place: |_, links, input| {
        let mut links = links.into_iter();
        input["video_url"] = links.next().into();
        input["audio_url"] = links.next().into();
    },
    largest: Largest::NONE,
};

/// A sound, after the picture of whoever is heard or the one a video starts on.
fn place_picture_and_sound(_: &JobRequest, mut links: Vec<String>, input: &mut Value) {
    input["audio_url"] = links.pop().into();
    if let Some(picture) = links.pop() {
        input["image_url"] = picture.into();
    }
}

/// Of somebody to speak like.
const BY_ONE_SOUND: Takes = Takes::Several {
    place: |_, links, input| input["audio_url"] = links.into_iter().next().into(),
    largest: Largest::NONE,
};

/// The Model whose Endpoint is `id`.
pub(super) fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| (model.endpoint)().id.0 == id)
}

// How good each Model is goes by the boards of Artificial Analysis, where
// people choose the better of two results without knowing whose they are. An
// Endpoint's quality is how often its Model is expected to be chosen over one
// rated 1000, which is `1 / (1 + 10^((1000 - rating) / 400))`. The ratings
// were read on 2026-12-24, from
// <https://artificialanalysis.ai/image/leaderboard/text-to-image>,
// <https://artificialanalysis.ai/video/leaderboard/text-to-video> and
// <https://artificialanalysis.ai/video/leaderboard/image-to-video>, and on
// 2027-01-01 from <https://artificialanalysis.ai/text-to-speech/leaderboard> and
// <https://artificialanalysis.ai/music/leaderboard/instrumental>.
// They are of the Models as their vendors serve them, some with sound.
//
// No page of fal's says how long a Model typically takes, so no Endpoint here
// does.

/// The day the pages of the Models below were read.
const CHECKED: Date = Date::new(2026, 12, 24).expect("a day in December");

/// The day those were read that came with Characters, cameras and Control
/// Maps, and the ratings of these.
const CHECKED_M4: Date = Date::new(2026, 12, 31).expect("a day in December");

/// The day those were read that came with speech, music, foley and lip-sync, and
/// the ratings of these.
const CHECKED_M5: Date = Date::new(2027, 1, 1).expect("New Year's Day");

/// Z-Image Turbo by Tongyi-MAI.
///
/// - Price and use: <https://fal.ai/models/fal-ai/z-image/turbo> says "$0.005
///   per megapixel" and "Commercial use permitted". It doesn't say whether a
///   started megapixel is billed as a whole one, as other Models' pages do,
///   and [`PriceUnit`] couldn't express that.
/// - Rights: the Model's licence is Apache-2.0,
///   <https://huggingface.co/Tongyi-MAI/Z-Image-Turbo>.
/// - Seed: "The same seed and the same prompt given to the same version of
///   the model will output the same image every time",
///   <https://fal.ai/models/fal-ai/z-image/turbo/api>.
fn z_image_turbo() -> EndpointDescriptor {
    EndpointDescriptor {
        // Rated 935.
        quality: 0.41,
        // A vertical still of 1080 by 1920.
        est_cost_usd: 0.010_368,
        price: Some(Price::new(
            Usd::from_nanos(5_000_000),
            PriceUnit::Megapixel,
            CHECKED,
        )),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        reproducible: true,
        ..EndpointDescriptor::new(
            "fal-ai/z-image/turbo",
            FAL,
            "z-image-turbo",
            // fal names no version, so this is the day it was looked at.
            "2026-12-23",
            &[Capability::TextToImage],
        )
    }
}

/// The most pixels Z-Image Turbo makes: "up to 4 megapixels", such as 2048
/// by 2048.
const Z_IMAGE_TURBO_PIXELS: u64 = 4 << 20;

/// <https://fal.ai/models/fal-ai/z-image/turbo/api>. What it leaves out keeps
/// fal's default; what costs more is said to be off.
fn z_image_turbo_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToImage {
        prompt,
        frame_size,
        seed,
        ..
    } = request
    else {
        return Err(not_offered(request));
    };
    let (width, height) = (frame_size.width(), frame_size.height());
    if u64::from(width) * u64::from(height) > Z_IMAGE_TURBO_PIXELS {
        return Err(ProviderError::Unsupported {
            reason: format!("it makes pictures of up to 4 megapixels, not {width}x{height}"),
        });
    }
    Ok(json!({
        "prompt": prompt,
        "image_size": { "width": width, "height": height },
        "seed": seed,
        "num_images": 1,
        "output_format": "png",
        "enable_prompt_expansion": false,
    }))
}

/// Z-Image Turbo with a ControlNet, steered by the map it is given.
///
/// - Price: <https://fal.ai/models/fal-ai/z-image/turbo/controlnet> lists
///   "$0.0065" for a megapixel.
/// - Limits: its `/api` page has one image and one `control_scale` for it, 0
///   to 1, of which 0.75 is the default. Its `preprocess` can make a map of
///   edges, depth or pose out of a picture, which says what the ControlNet
///   knows, and "none" takes the map as it is.
/// - Use: fal's registry has it as "commercial".
/// - The rest is as with [`z_image_turbo`].
///
/// Read 2026-12-31.
fn z_image_controlled() -> EndpointDescriptor {
    let free = z_image_turbo();
    EndpointDescriptor {
        id: EndpointId("fal-ai/z-image/turbo/controlnet".to_owned()),
        model_hash: "2026-12-31".to_owned(),
        // A vertical still of 1080 by 1920.
        est_cost_usd: 0.013_478,
        price: Some(Price::new(
            Usd::from_nanos(6_500_000),
            PriceUnit::Megapixel,
            CHECKED_M4,
        )),
        limits: Limits {
            controls: ControlLimits {
                images: ControlKind::ALL.into(),
                strength: Some(none_to_all(750_000)),
                ..ONE_MAP
            },
            ..Limits::default()
        },
        media_terms: Some(MEDIA_TERMS.to_owned()),
        ..free
    }
}

const ONE_MAP: ControlLimits = ControlLimits {
    images: Vec::new(),
    videos: Vec::new(),
    most: 1,
    needed: true,
    strength: None,
};

/// Strengths from 0 to 1, of which so many millionths are recommended.
const fn none_to_all(auto: i64) -> StrengthRange {
    StrengthRange {
        min: Millionths::ZERO,
        max: Millionths::ONE,
        auto: Millionths::from_millionths(auto).expect("no more than one"),
    }
}

/// It works out no map itself: the one it is given is one.
fn z_image_controlled_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = z_image_turbo_input(request)?;
    input["control_scale"] = steered_by(request)?.into();
    input["preprocess"] = "none".into();
    Ok(input)
}

/// How strongly the one Control Map of `request` is to steer.
fn steered_by(request: &JobRequest) -> Result<f64, ProviderError> {
    let [map] = request.controls() else {
        return Err(ProviderError::Unsupported {
            reason: "it is steered by one Control Map".to_owned(),
        });
    };
    let strength = map.strength.ok_or_else(|| ProviderError::Unsupported {
        reason: "it wasn't told how strongly to be steered".to_owned(),
    })?;
    Ok(strength.value())
}

/// Seedream 4.5 by ByteDance.
///
/// - Price and use: <https://fal.ai/models/fal-ai/bytedance/seedream/v4.5/text-to-image>
///   says "$0.04 per image" and "Commercial use permitted under partner
///   agreement".
/// - Limits: "Width and height must be between 1920 and 4096, or total number
///   of pixels must be between 2560*1440 and 4096*4096",
///   <https://fal.ai/models/fal-ai/bytedance/seedream/v4.5/text-to-image/api>.
///   Any of these shapes at one of these resolutions meets both. It would take
///   wider ones up to 32:15, but not at both.
/// - It takes a seed. Nobody says that the same one gives the same picture.
fn seedream() -> EndpointDescriptor {
    let aspect =
        |&(width, height): &(u32, u32)| Aspect::new(width, height).expect("a shape has two sides");
    EndpointDescriptor {
        // Rated 1030.
        quality: 0.54,
        est_cost_usd: 0.04,
        price: Some(Price::new(
            Usd::from_nanos(40_000_000),
            PriceUnit::Job,
            CHECKED,
        )),
        limits: Limits {
            aspects: SEEDREAM_SHAPES.iter().map(aspect).collect(),
            resolutions: vec![resolution(*SEEDREAM_SIDES.start()), resolution(2160)],
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        ..EndpointDescriptor::new(
            "fal-ai/bytedance/seedream/v4.5/text-to-image",
            FAL,
            "seedream-4.5",
            "2026-12-24",
            &[Capability::TextToImage],
        )
    }
}

const SEEDREAM_SHAPES: [(u32, u32); 9] = [
    (9, 16),
    (2, 3),
    (3, 4),
    (4, 5),
    (1, 1),
    (5, 4),
    (4, 3),
    (3, 2),
    (16, 9),
];

/// How long each side of a picture may be, in pixels.
const SEEDREAM_SIDES: RangeInclusive<u32> = 1920..=4096;

/// Seedream 4.5, making a picture from others: of Characters by what their
/// references show.
///
/// - Price: <https://fal.ai/models/fal-ai/bytedance/seedream/v4.5/edit> says
///   "$0.04" for each image, which are those it makes, however many it is
///   given.
/// - Limits: "Presently, up to 10 image inputs are allowed", and the field is
///   required, <https://fal.ai/models/fal-ai/bytedance/seedream/v4.5/edit/api>.
///   The sizes are those of [`seedream`].
/// - The rest is as with [`seedream`].
///
/// Read 2026-12-31.
fn seedream_edit() -> EndpointDescriptor {
    let made = seedream();
    EndpointDescriptor {
        id: EndpointId("fal-ai/bytedance/seedream/v4.5/edit".to_owned()),
        model_hash: "2026-12-31".to_owned(),
        // Rated 1038, on the board for editing:
        // <https://artificialanalysis.ai/image/leaderboard/editing>.
        quality: 0.55,
        price: Some(Price::new(
            Usd::from_nanos(40_000_000),
            PriceUnit::Job,
            CHECKED_M4,
        )),
        limits: Limits {
            characters: ANY_TEN,
            ..made.limits.clone()
        },
        media_terms: Some(MEDIA_TERMS.to_owned()),
        ..made
    }
}

/// Ten images, of one Character or of ten.
const ANY_TEN: CharacterLimits = CharacterLimits {
    most: 10,
    images_each: 10,
    images: 10,
    fewest_each: 1,
    least_side: 0,
    longest: None,
    needed: true,
};

/// Its page calls the pictures "Figure 1" and so on.
fn seedream_edit_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = seedream_input(request)?;
    let JobRequest::TextToImage { prompt, .. } = request else {
        return Err(not_offered(request));
    };
    shows_somebody(request)?;
    let token = |index| format!("Figure {}", index + 1);
    input["prompt"] = characters::introduced(prompt, request, token).into();
    Ok(input)
}

/// Refuses a request without Characters, for a Model that needs some.
fn shows_somebody(request: &JobRequest) -> Result<(), ProviderError> {
    match request.characters() {
        [] => Err(ProviderError::Unsupported {
            reason: "it makes nothing without a Character".to_owned(),
        }),
        _ => Ok(()),
    }
}

/// The only number that costs more is that of the pictures.
fn seedream_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToImage {
        prompt,
        frame_size,
        seed,
        ..
    } = request
    else {
        return Err(not_offered(request));
    };
    let (width, height) = (frame_size.width(), frame_size.height());
    if ![width, height]
        .iter()
        .all(|side| SEEDREAM_SIDES.contains(side))
    {
        return Err(ProviderError::Unsupported {
            reason: format!(
                "it makes pictures with sides of 1920 to 4096 pixels, not {width}x{height}"
            ),
        });
    }
    Ok(json!({
        "prompt": prompt,
        "image_size": { "width": width, "height": height },
        "seed": seed,
        "num_images": 1,
        "max_images": 1,
    }))
}

/// Veo 3.1 Lite by Google, without sound.
///
/// - Price and limits: <https://fal.ai/models/fal-ai/veo3.1/lite> and
///   <https://fal.ai/models/fal-ai/veo3.1/lite/image-to-video> say "For every
///   second of video you generate you will be charged $0.05 for 720p with
///   audio, $0.03 for 720p without audio, $0.08 for 1080p with audio or $0.05
///   for 1080p without audio", "4, 6, or 8 second duration" and "16:9 and 9:16
///   aspect ratios". A [`Price`] can't go by the audio, so none is asked for.
/// - Use: both pages say "commercial".
/// - It takes a seed. Nobody says that the same one gives the same video.
fn veo_lite(id: &str, capability: Capability, quality: f32) -> EndpointDescriptor {
    EndpointDescriptor {
        quality,
        // Eight seconds, vertical, at 720p.
        est_cost_usd: 0.24,
        price: Some(Price {
            by_resolution: vec![at(1080, 50_000_000)],
            ..Price::new(
                Usd::from_nanos(30_000_000),
                PriceUnit::OutputSecond,
                CHECKED,
            )
        }),
        limits: VEO_LITE.limits(),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        ..EndpointDescriptor::new(id, FAL, "veo-3.1-lite", "2026-12-23", &[capability])
    }
}

fn veo_lite_from_text() -> EndpointDescriptor {
    // Rated 950.
    veo_lite("fal-ai/veo3.1/lite", Capability::TextToVideo, 0.43)
}

fn veo_lite_from_image() -> EndpointDescriptor {
    let mut endpoint = veo_lite(
        "fal-ai/veo3.1/lite/image-to-video",
        Capability::ImageToVideo,
        // Rated 933.
        0.40,
    );
    endpoint.limits.inputs = vec![MediaKind::Image];
    endpoint.media_terms = Some(MEDIA_TERMS.to_owned());
    endpoint
}

const VEO_LITE: Videos = Videos {
    shapes: &[(16, 9), (9, 16)],
    resolutions: &[720, 1080],
    seconds: 4..=8,
    step: 2,
    longest_prompt: 20_000,
};

/// <https://fal.ai/models/fal-ai/veo3.1/lite/api> and
/// <https://fal.ai/models/fal-ai/veo3.1/lite/image-to-video/api>. The prompt
/// is the user's, so it isn't rewritten if a check turns it down.
fn veo_lite_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let (JobRequest::TextToVideo { seed, .. } | JobRequest::ImageToVideo { seed, .. }) = request
    else {
        return Err(not_offered(request));
    };
    let asked = VEO_LITE.asked(request)?;
    Ok(json!({
        "prompt": asked.prompt,
        "aspect_ratio": asked.shape,
        "duration": format!("{}s", asked.seconds),
        "resolution": asked.resolution,
        "generate_audio": false,
        "auto_fix": false,
        "seed": seed,
    }))
}

/// Grok Imagine Video 1.5 Lite by xAI, without sound.
///
/// - Price: <https://fal.ai/models/xai/grok-imagine-video/v1.5/lite/text-to-video>
///   says "Priced per second of output video, by resolution: 480p at
///   $0.02/sec, 720p at $0.03/sec, 1080p at $0.14/sec". Its example of six
///   seconds came out 6.04 seconds long. The price of its text to video is
///   the same with sound, but its image to video costs $0.01 more for the
///   picture. A [`Price`] can't say that, so that one isn't offered.
/// - Use: the page says "commercial".
/// - It takes no seed.
fn grok_lite() -> EndpointDescriptor {
    EndpointDescriptor {
        // Rated 987.
        quality: 0.48,
        // Six seconds at 720p.
        est_cost_usd: 0.18,
        price: Some(Price {
            by_resolution: vec![at(480, 20_000_000), at(1080, 140_000_000)],
            ..Price::new(
                Usd::from_nanos(30_000_000),
                PriceUnit::OutputSecond,
                CHECKED,
            )
        }),
        limits: GROK_LITE.limits(),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        ..EndpointDescriptor::new(
            "xai/grok-imagine-video/v1.5/lite/text-to-video",
            FAL,
            "grok-imagine-video-1.5-lite",
            "2026-12-23",
            &[Capability::TextToVideo],
        )
    }
}

const GROK_LITE: Videos = Videos {
    shapes: &[
        (16, 9),
        (4, 3),
        (3, 2),
        (1, 1),
        (2, 3),
        (3, 4),
        (9, 16),
        (21, 9),
        (5, 2),
    ],
    resolutions: &[480, 720, 1080],
    seconds: 1..=15,
    step: 1,
    longest_prompt: 4_096,
};

/// <https://fal.ai/models/xai/grok-imagine-video/v1.5/lite/text-to-video/api>.
fn grok_lite_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToVideo { .. } = request else {
        return Err(not_offered(request));
    };
    let asked = GROK_LITE.asked(request)?;
    Ok(json!({
        "prompt": asked.prompt,
        "aspect_ratio": asked.shape,
        "duration": asked.seconds,
        "resolution": asked.resolution,
        "generate_audio": false,
    }))
}

/// Wan 3.0 by Alibaba, without sound.
///
/// - Price: <https://fal.ai/models/alibaba/wan-3.0/text-to-video> and
///   <https://fal.ai/models/alibaba/wan-3.0/image-to-video> say "For every
///   second of video you generate, you will be charged $0.05 480p, $0.10 720p,
///   or $0.20 1080p", and that this is "subject to change". Sound costs
///   nothing more, and a Take has none.
/// - Limits: the `/api` page of each. It doesn't say how large a picture may
///   be.
/// - Use: both pages say "Commercial use", and no more than that. They quote
///   no terms of the vendor.
/// - It takes a seed. Nobody says that the same one gives the same video.
fn wan(id: &str, capability: Capability, quality: f32) -> EndpointDescriptor {
    EndpointDescriptor {
        quality,
        // Five seconds at 720p, as in the pages' example.
        est_cost_usd: 0.50,
        price: Some(Price {
            by_resolution: vec![at(480, 50_000_000), at(1080, 200_000_000)],
            ..Price::new(
                Usd::from_nanos(100_000_000),
                PriceUnit::OutputSecond,
                CHECKED,
            )
        }),
        limits: WAN.limits(),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        ..EndpointDescriptor::new(id, FAL, "wan-3.0", "2026-12-24", &[capability])
    }
}

fn wan_from_text() -> EndpointDescriptor {
    // Rated 1168.
    wan(
        "alibaba/wan-3.0/text-to-video",
        Capability::TextToVideo,
        0.72,
    )
}

fn wan_from_image() -> EndpointDescriptor {
    let mut endpoint = wan(
        "alibaba/wan-3.0/image-to-video",
        Capability::ImageToVideo,
        // Rated 1107.
        0.65,
    );
    endpoint.limits.inputs = vec![MediaKind::Image];
    endpoint.media_terms = Some(MEDIA_TERMS.to_owned());
    endpoint
}

const WAN: Videos = Videos {
    shapes: &[(16, 9), (4, 3), (1, 1), (3, 4), (9, 16)],
    resolutions: &[480, 720, 1080],
    seconds: 2..=30,
    step: 1,
    longest_prompt: 20_000,
};

/// It rewrites the prompt unless told not to, which fal says "is likely to
/// degrade generation quality". So that is left as it is.
fn wan_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let (JobRequest::TextToVideo { seed, .. } | JobRequest::ImageToVideo { seed, .. }) = request
    else {
        return Err(not_offered(request));
    };
    let asked = WAN.asked(request)?;
    Ok(json!({
        "prompt": asked.prompt,
        "aspect_ratio": asked.shape,
        "duration": asked.seconds,
        "resolution": asked.resolution,
        "audio": false,
        // "0-2,147,483,647".
        "seed": seed % (1 << 31),
    }))
}

/// Wan 3.0, making a video of Characters by what their references show.
///
/// - Price: <https://fal.ai/models/alibaba/wan-3.0/reference-to-video> says
///   the same as [`wan`]'s pages. Only "Input video duration is billed in
///   addition", and it is given none.
/// - Limits: "Up to 10 reference image URLs", on its `/api` page. It says
///   nothing of how large one may be. It has no field for a first image.
/// - The rest is as with [`wan`].
///
/// Read 2026-12-31.
fn wan_from_references() -> EndpointDescriptor {
    let mut endpoint = wan(
        "alibaba/wan-3.0/reference-to-video",
        Capability::TextToVideo,
        // Rated 1169, from text alone.
        0.73,
    );
    endpoint.model_hash = "2026-12-31".to_owned();
    if let Some(price) = &mut endpoint.price {
        price.checked = CHECKED_M4;
    }
    endpoint.limits.characters = ANY_TEN;
    endpoint.media_terms = Some(MEDIA_TERMS.to_owned());
    endpoint
}

/// "Reference media can be addressed positionally, e.g. 'the subject in Image
/// 1 walks past Video 1'."
fn wan_from_references_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToVideo { prompt, .. } = request else {
        return Err(not_offered(request));
    };
    shows_somebody(request)?;
    let mut input = wan_input(request)?;
    let told = camera::in_words(prompt, request);
    let said = characters::introduced(&told, request, |index| format!("Image {}", index + 1));
    WAN.takes(&said)?;
    input["prompt"] = said.into();
    Ok(input)
}

/// Kling 4 by Kuaishou, making a video of Characters by what their references
/// show, from a first image or without one.
///
/// - Price: <https://fal.ai/models/kling/v4/reference-to-video> says "Without
///   video input, each second of output costs $0.157 at 720p, $0.235 at 1080p,
///   or $0.549 at 4K". It is given none, and no HDR is asked for. The price
///   has the sound in it, which can't be left out.
/// - Limits: its `/api` page has 3 to 30 seconds and up to 7 elements, each
///   with a "frontal image (main view)" and "additional views of the element
///   from different angles (1-3)". So a Character needs two images. What its
///   schema says of an image is [`kling_takes`].
/// - Its `elements` are optional there, but this is the Model for references,
///   and nobody says what it does without any.
/// - Use: fal's registry has it as "commercial".
/// - It takes no seed.
///
/// Read 2026-12-31. Kling 3's image to video takes elements too, but its page
/// doesn't say how many, nor how large its videos are.
fn kling() -> EndpointDescriptor {
    EndpointDescriptor {
        // Rated 1144 from text and 1134 from an image. This is by the lower.
        quality: 0.68,
        // Five seconds at 720p.
        est_cost_usd: 0.785,
        price: Some(Price {
            by_resolution: vec![at(1080, 235_000_000), at(2160, 549_000_000)],
            ..Price::new(
                Usd::from_nanos(157_000_000),
                PriceUnit::OutputSecond,
                CHECKED_M4,
            )
        }),
        limits: Limits {
            inputs: vec![MediaKind::Image],
            characters: ELEMENTS,
            ..KLING.limits()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(MEDIA_TERMS.to_owned()),
        ..EndpointDescriptor::new(
            "kling/v4/reference-to-video",
            FAL,
            "kling-4.0",
            "2026-12-31",
            &[Capability::TextToVideo, Capability::ImageToVideo],
        )
    }
}

/// Kling 4 Flash, which is [`kling`] for less.
///
/// - Price: <https://fal.ai/models/kling/v4/flash/reference-to-video> says
///   "Video costs $0.094 per second at 720p".
/// - Limits: its `/api` page has 3 to 20 seconds, at 720p only.
///
/// Read 2026-12-31.
fn kling_flash() -> EndpointDescriptor {
    let dearer = kling();
    EndpointDescriptor {
        id: EndpointId("kling/v4/flash/reference-to-video".to_owned()),
        model: ModelId("kling-4.0-flash".to_owned()),
        // No board rates it. It is taken to be as good as Kling 3, which is
        // rated 1000 on both.
        quality: 0.50,
        est_cost_usd: 0.47,
        price: Some(Price::new(
            Usd::from_nanos(94_000_000),
            PriceUnit::OutputSecond,
            CHECKED_M4,
        )),
        limits: Limits {
            inputs: vec![MediaKind::Image],
            characters: ELEMENTS,
            ..KLING_FLASH.limits()
        },
        ..dearer
    }
}

const KLING: Videos = Videos {
    shapes: &[(16, 9), (9, 16), (1, 1), (4, 3), (3, 4), (21, 9)],
    resolutions: &[720, 1080, 2160],
    seconds: 3..=30,
    step: 1,
    longest_prompt: 26_000,
};

const KLING_FLASH: Videos = Videos {
    resolutions: &[720],
    seconds: 3..=20,
    ..KLING
};

const ELEMENTS: CharacterLimits = CharacterLimits {
    most: 7,
    images_each: 4,
    images: 28,
    fewest_each: 2,
    // "Min width: 300px, Min height: 300px, Min aspect ratio: 0.40, Max aspect
    // ratio: 2.50".
    least_side: 300,
    longest: Aspect::new(5, 2),
    needed: true,
};

/// "Max file size: 30.0MB", in millions of bytes to be on the safe side.
const KLING_LARGEST: u64 = 30_000_000;

fn kling_input(request: &JobRequest) -> Result<Value, ProviderError> {
    kling_input_of(&KLING, request)
}

fn kling_flash_input(request: &JobRequest) -> Result<Value, ProviderError> {
    kling_input_of(&KLING_FLASH, request)
}

fn kling_input_of(videos: &Videos, request: &JobRequest) -> Result<Value, ProviderError> {
    let asked = videos.asked(request)?;
    shows_somebody(request)?;
    for picture in request.inputs() {
        kling_takes(&picture.spec)?;
    }
    let token = |index| format!("@Element{}", index + 1);
    let said = characters::introduced_whole(&asked.prompt, request, token);
    videos.takes(&said)?;
    Ok(json!({
        "prompt": said,
        "aspect_ratio": asked.shape,
        "duration": asked.seconds,
        "resolution": match asked.resolution.as_str() {
            "2160p" => "4k",
            offered => offered,
        },
    }))
}

/// "Min width: 300px, Min height: 300px, Min aspect ratio: 0.40, Max aspect
/// ratio: 2.50". Said before anything is uploaded.
fn kling_takes(picture: &MediaSpec) -> Result<(), ProviderError> {
    let Some((width, height)) = picture.size() else {
        return Err(ProviderError::Unsupported {
            reason: "it takes a picture".to_owned(),
        });
    };
    let (short, long) = (width.min(height), width.max(height));
    let unsupported = |why: &str| {
        Err(ProviderError::Unsupported {
            reason: format!("a picture of {width}x{height} pixels is {why}"),
        })
    };
    if short < 300 {
        return unsupported("smaller than the 300x300 it takes at least");
    }
    if u64::from(long) * 2 > u64::from(short) * 5 {
        return unsupported("more than 2.5 times as long as it is wide, and it takes none that is");
    }
    Ok(())
}

/// A first image has its own field, and each Character is an element: the
/// first of its images is the main view.
fn place_elements(request: &JobRequest, links: Vec<String>, input: &mut Value) {
    let mut links = links.into_iter();
    if let JobRequest::ImageToVideo { .. } = request {
        input["start_image_url"] = links.next().into();
    }
    let elements = request.characters().iter().map(|character| {
        let mut views = links.by_ref().take(character.images.len());
        json!({
            "frontal_image_url": views.next(),
            "reference_image_urls": views.collect::<Vec<_>>(),
        })
    });
    input["elements"] = elements.collect();
}

/// MiniMax H3 Max with its camera adapter, which makes a video from a picture
/// and follows a camera's path.
///
/// - Price: <https://fal.ai/models/minimax/h3-max/camera-controls> says "Video
///   costs $0.05 per second at 480p, $0.08 per second at 768p and $0.16 per
///   second at 1080p".
/// - Limits: its `/api` page has those resolutions. For the lengths see
///   [`H3_FRAMES`]. A video is of the shape of its first image, so there is
///   no field for that.
/// - Use: fal's registry has it as "commercial".
/// - It takes one pose for each Frame and says nothing of a lens.
///
/// Read 2026-12-31.
fn h3_camera() -> EndpointDescriptor {
    EndpointDescriptor {
        // No board rates it with the adapter. Without, it is rated 1114, but
        // this one is for a scene that is "frozen", as the prompt it has of
        // its own says. So it is a middling one, and only for a camera that
        // moves.
        quality: 0.50,
        // Five seconds at 768p, as in the page's example.
        est_cost_usd: 0.40,
        price: Some(Price {
            by_resolution: vec![at(480, 50_000_000), at(1080, 160_000_000)],
            ..Price::new(
                Usd::from_nanos(80_000_000),
                PriceUnit::OutputSecond,
                CHECKED_M4,
            )
        }),
        limits: Limits {
            resolutions: [480, 768, 1080].map(resolution).into(),
            durations: Durations::Between {
                min: h3_seconds(*H3_FRAMES.start()),
                max: h3_seconds(*H3_FRAMES.end()),
                step: Some(h3_seconds(H3_STEP)),
            },
            inputs: vec![MediaKind::Image],
            camera: CameraForm::Path { lens: false },
            camera_needed: true,
            first_image_shapes: true,
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(MEDIA_TERMS.to_owned()),
        takes_seed: true,
        ..EndpointDescriptor::new(
            "minimax/h3-max/camera-controls",
            FAL,
            "minimax-h3-max-camera",
            "2026-12-31",
            &[Capability::ImageToVideo],
        )
    }
}

/// How many Frames its videos have, every [`H3_STEP`] from the first.
///
/// Its page has "0.92–15" seconds, and "The output can run up to about 0.7 s
/// longer than requested". It doesn't say which lengths it makes, but both
/// numbers are those of 22 Frames and of 17 more at 24 a second. So those are
/// the lengths offered here: what is asked for is then what is made and paid
/// for, and the poses are at its own Frames. The shortest is left out, as it
/// is a little under 0.92.
const H3_FRAMES: RangeInclusive<i64> = 39..=345;
const H3_STEP: i64 = 17;
const H3_RATE: u32 = 24;

fn h3_seconds(frames: i64) -> Rational {
    Rational::new(frames, H3_RATE).expect("a rate")
}

/// "Up to 50,000 characters."
const H3_LONGEST_PROMPT: usize = 50_000;

/// The poses go in the camera's own axes from the first Frame on, in metres.
/// "One model unit is the depth of the nearest scene content in the first
/// frame, so a Blender scene whose nearest object is 5 m away needs 0.2": the
/// distance the camera is focused at stands for that depth.
fn h3_camera_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::ImageToVideo {
        first_image,
        prompt,
        duration,
        frame_size,
        resolution,
        camera,
        seed,
        ..
    } = request
    else {
        return Err(not_offered(request));
    };
    let unsupported = |reason| Err(ProviderError::Unsupported { reason });
    if prompt.chars().count() > H3_LONGEST_PROMPT {
        return unsupported(format!(
            "it takes a prompt of up to {H3_LONGEST_PROMPT} characters"
        ));
    }
    let image =
        (first_image.spec.size()).and_then(|(width, height)| Format::new(width, height).ok());
    if !image.is_some_and(|image| image.is_about(*frame_size)) {
        return unsupported(format!(
            "its videos have the shape of their first image, which isn't that of {}x{}",
            frame_size.width(),
            frame_size.height()
        ));
    }
    let mut lengths = H3_FRAMES.step_by(H3_STEP as usize);
    let Some(frames) = lengths.find(|&frames| h3_seconds(frames) == *duration) else {
        return unsupported(format!("it makes no video of {duration} seconds"));
    };
    let offered = [480, 768, 1080].map(self::resolution);
    let Some(resolution) = resolution.filter(|asked| offered.contains(asked)) else {
        return unsupported("it makes no video of this resolution".to_owned());
    };
    let mut input = json!({
        "prompt": prompt,
        // Never above, or it might make the next length.
        "duration": (frames * 1000 / i64::from(H3_RATE)) as f64 / 1000.0,
        "resolution": format!("{}P", resolution.short_side()),
        "prompt_expansion_mode": "disabled",
        "seed": seed % (1 << 31),
    });
    if let Some(path) = camera {
        let poses = camera::since_the_first(path, (0..frames).map(h3_seconds));
        let focused = path.at(Rational::ZERO).focus_distance.value();
        input["camera_poses"] = json!({ "convention": "blender", "c2w": poses });
        input["camera_poses_scale"] = (1.0 / focused).into();
    }
    Ok(input)
}

/// LTX 2.3 by Lightricks, distilled, making a video that follows another: a
/// Control Map, with a first image or without one.
///
/// - Price: <https://fal.ai/models/fal-ai/ltx-2.3-22b/distilled/reference-video-to-video>
///   says "$0.001205 per megapixel of generated video data (width × height ×
///   frames), rounded up", and that 121 Frames of 1280 by 720 cost $0.1344.
///   So it isn't the megapixels that are rounded.
/// - Limits: its `/api` page has 9 to 481 Frames, at 1 to 60 a second. LTX
///   itself makes 1 and a multiple of 8, as both of those are, so only such
///   counts are offered. The page doesn't say how large a video may be. The
///   ones offered are the usual sizes.
/// - Control Maps: one, whose `preprocessor` can be "depth", "canny", "pose"
///   or "none", for the "union" adapter that knows all three. The
///   `video_strength` is 0 to 1, of which 1 is the default.
/// - Camera: one of the moves of `camera_lora`, [`ltx_move`].
/// - Use: fal's registry has it as "commercial".
///
/// Read 2026-12-31.
fn ltx() -> EndpointDescriptor {
    EndpointDescriptor {
        // LTX 2.3 is rated 836 from an image, not distilled.
        quality: 0.28,
        // Its page's example.
        est_cost_usd: 0.1344,
        price: Some(Price::new(
            Usd::from_nanos(1_205_000),
            PriceUnit::FrameMegapixel,
            CHECKED_M4,
        )),
        limits: Limits {
            resolutions: [480, 720, 1080].map(resolution).into(),
            frames: Some(LTX_FRAMES),
            inputs: vec![MediaKind::Image],
            camera: CameraForm::Moves {
                named: LTX_MOVES.map(|(direction, _)| direction).into(),
                several: false,
            },
            controls: ControlLimits {
                videos: ControlKind::ALL.into(),
                strength: Some(none_to_all(1_000_000)),
                ..ONE_MAP
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(MAP_TERMS.to_owned()),
        takes_seed: true,
        ..EndpointDescriptor::new(
            "fal-ai/ltx-2.3-22b/distilled/reference-video-to-video",
            FAL,
            "ltx-2.3-22b-distilled",
            "2026-12-31",
            &[Capability::ImageToVideo, Capability::TextToVideo],
        )
    }
}

const LTX_FRAMES: FrameCounts = FrameCounts {
    min: 9,
    max: 481,
    step: 8,
};

/// The moves of its `camera_lora`. It turns the camera in none of them, and
/// calls every way along the ground a dolly.
const LTX_MOVES: [(MoveDirection, &str); 6] = [
    (MoveDirection::DollyIn, "dolly_in"),
    (MoveDirection::DollyOut, "dolly_out"),
    (MoveDirection::TruckLeft, "dolly_left"),
    (MoveDirection::TruckRight, "dolly_right"),
    (MoveDirection::PedestalUp, "jib_up"),
    (MoveDirection::PedestalDown, "jib_down"),
];

/// Its name for the Camera Move that `request` has it make, or for none.
fn ltx_move(request: &JobRequest) -> &'static str {
    let told = camera::of(request).and_then(|(path, duration)| {
        let form = ltx().limits.camera;
        form.told(path, duration).first().copied()
    });
    let named = told.and_then(|told| {
        let mut moves = LTX_MOVES.iter();
        moves.find(|(direction, _)| *direction == told.direction)
    });
    named.map_or("none", |(_, name)| name)
}

/// What both of its Endpoints are told of a video. Everything they would work out
/// for themselves is said: its size, length and rate, and a longer prompt.
fn ltx_video_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let (JobRequest::TextToVideo {
        prompt,
        frame_size,
        seed,
        ..
    }
    | JobRequest::ImageToVideo {
        prompt,
        frame_size,
        seed,
        ..
    }) = request
    else {
        return Err(not_offered(request));
    };
    let Steady { frames, rate, .. } = Steady::of_video_asked_for(request)?;
    let FrameCounts { min, max, step } = LTX_FRAMES;
    let unsupported = |reason| Err(ProviderError::Unsupported { reason });
    if !(min..=max).step_by(step as usize).any(|n| n == frames) {
        return unsupported(format!("it makes no video of {frames} Frames"));
    }
    let rate = rate.num() as f64 / f64::from(rate.den());
    if !(1.0..=60.0).contains(&rate) {
        return unsupported(format!("it makes no video of {rate} Frames a second"));
    }
    Ok(json!({
        "prompt": prompt,
        "video_size": { "width": frame_size.width(), "height": frame_size.height() },
        "num_frames": frames,
        "fps": rate,
        "camera_lora": ltx_move(request),
        "enable_prompt_expansion": false,
        "seed": seed % (1 << 31),
    }))
}

/// The video is as long as it is asked to be, whatever the map is, and has no
/// sound.
fn ltx_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let strength = steered_by(request)?;
    let mut input = ltx_video_input(request)?;
    input["match_video_length"] = false.into();
    input["match_input_fps"] = false.into();
    input["generate_audio"] = false.into();
    input["video_strength"] = strength.into();
    input["preprocessor"] = "none".into();
    input["ic_lora_type"] = "union".into();
    Ok(input)
}

/// LTX 2.3 by Lightricks, distilled, making a video that goes with a sound, from
/// a first image or without one. It is [`ltx`]'s Model at [`ltx`]'s price, on
/// <https://fal.ai/models/fal-ai/ltx-2.3-22b/distilled/audio-to-video>, whose
/// page has the same counts of Frames and the same moves of the camera. It says
/// nothing of how long the sound may be.
///
/// Read 2027-01-01.
fn ltx_driven() -> EndpointDescriptor {
    let ltx = ltx();
    EndpointDescriptor {
        price: Some(Price::new(
            Usd::from_nanos(1_205_000),
            PriceUnit::FrameMegapixel,
            CHECKED_M5,
        )),
        limits: Limits {
            controls: ControlLimits::default(),
            driving_audio: DrivingAudio::Needed,
            ..ltx.limits
        },
        media_terms: Some(SPOKEN_TERMS.to_owned()),
        quality: ltx.quality,
        est_cost_usd: ltx.est_cost_usd,
        output_rights: ltx.output_rights,
        usage_terms: ltx.usage_terms,
        takes_seed: true,
        ..EndpointDescriptor::new(
            "fal-ai/ltx-2.3-22b/distilled/audio-to-video",
            FAL,
            "ltx-2.3-22b-distilled",
            "2027-01-01",
            &[Capability::ImageToVideo, Capability::TextToVideo],
        )
    }
}

/// The sound is as long as the video already. At an `audio_strength` of 1 the
/// Model "will use the input audio without modification".
fn ltx_driven_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = ltx_video_input(request)?;
    input["match_audio_length"] = false.into();
    input["audio_strength"] = 1.0.into();
    Ok(input)
}

/// Video Depth Anything Small, which maps the depth of a video.
///
/// - Price: <https://fal.ai/models/fal-ai/depth-anything-video> says "Your
///   request will cost $0.04 per second of video", and not how a part of a
///   second is billed, so it counts as a whole one.
/// - Limits: "Max frames to process (max 2400)", on the page's `/llms.txt`.
///   It cuts off what is over that without a word. A video larger than 1080p
///   is mapped at that size, and the map enlarged.
/// - Use: the page says "commercial".
/// - Rights: fal runs the Large Model unless told otherwise. That one and
///   Base are CC-BY-NC-4.0, and only Small is Apache-2.0,
///   <https://github.com/DepthAnything/Video-Depth-Anything>.
/// - Nobody says that the same video always gives the same map.
fn video_depth() -> EndpointDescriptor {
    EndpointDescriptor {
        // No board rates depth Models. Its paper has it err and flicker less
        // over videos than Depth Anything V2 Large, let alone the Small that
        // runs on this machine (temporal error 0.703 and 1.140, table 1 of
        // <https://arxiv.org/abs/2501.12375>). So it is better than that one,
        // and by how much is a guess.
        quality: 0.6,
        // Four seconds.
        est_cost_usd: 0.16,
        price: Some(Price::new(
            Usd::from_nanos(40_000_000),
            PriceUnit::StartedSecond,
            CHECKED,
        )),
        limits: Limits {
            inputs: vec![MediaKind::Video],
            source_frames: Some(VIDEO_DEPTH_FRAMES),
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(VIDEO_TERMS.to_owned()),
        ..EndpointDescriptor::new(
            "fal-ai/depth-anything-video",
            FAL,
            "video-depth-anything-small",
            "2026-12-24",
            &[Capability::DepthEstimation],
        )
    }
}

const VIDEO_DEPTH_FRAMES: u64 = 2400;

/// <https://fal.ai/models/fal-ai/depth-anything-video/api>. A grey map is
/// brighter where it is nearer: fal doesn't say so of this Model, but its
/// example is, and so is what the publisher's own code writes. Both take the
/// nearest and the farthest of the whole video for white and black.
fn video_depth_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::DepthEstimation { .. } = request else {
        return Err(not_offered(request));
    };
    Ok(json!({
        "model": "VDA-Small",
        "colormap": "grayscale",
        "resolution": "auto",
        "max_frames": VIDEO_DEPTH_FRAMES,
        "side_by_side": false,
        "include_raw_depths": false,
    }))
}

/// Chatterbox by Resemble AI, which speaks English like whoever is heard in a
/// recording.
///
/// - Price: <https://fal.ai/models/fal-ai/chatterbox/text-to-speech> says
///   "$0.025 per 1000 characters".
/// - Limits: its `/api` page has one recording and a text of "maximum 5000
///   characters". It names no length for the recording. The publisher's code
///   goes by the first ten seconds of it
///   (<https://github.com/resemble-ai/chatterbox>), so the minute here is ours:
///   no more of anybody's voice is to lie open at fal than is of use.
/// - Use: fal's registry has it as "commercial", and the Model's licence is MIT.
///   What it makes has the publisher's watermark in it, which can't be heard.
/// - Seed: "Assuming all other properties didn't change, a fixed seed should
///   always generate the exact same audio file."
/// - It says nothing of when a word is spoken.
///
/// Read 2027-01-01.
fn chatterbox() -> EndpointDescriptor {
    EndpointDescriptor {
        // Rated 1024.
        quality: 0.53,
        // A line of a hundred characters.
        est_cost_usd: 0.0025,
        price: Some(Price::new(
            Usd::from_nanos(25_000_000),
            PriceUnit::ThousandCharacters,
            CHECKED_M5,
        )),
        limits: Limits {
            speech: SpeechLimits {
                references: 1,
                reference_lengths: ReferenceLengths {
                    longest: Some(Rational::whole(60)),
                    ..ReferenceLengths::default()
                },
                languages: vec!["en".to_owned()],
                longest_text: Some(5000),
                ..SpeechLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(SOUND_TERMS.to_owned()),
        takes_seed: true,
        reproducible: true,
        ..EndpointDescriptor::new(
            "fal-ai/chatterbox/text-to-speech",
            FAL,
            "chatterbox",
            // fal names no version, so this is the day it was looked at.
            "2027-01-01",
            &[Capability::TextToSpeech],
        )
    }
}

/// Chatterbox Turbo, the smaller and faster one.
///
/// - Price: <https://fal.ai/models/fal-ai/chatterbox/text-to-speech/turbo> says
///   "$0.020 per 1000 characters".
/// - Limits: its `/api` page says "custom audio file (5-10 seconds)". The
///   publisher's code refuses one of exactly five seconds: "Audio prompt must be
///   longer than 5 seconds!" The tenth over that leaves room for a sound that
///   lost some samples on its way.
/// - The rest is as with [`chatterbox`]. Its seed is "for reproducible results".
///
/// Read 2027-01-01.
fn chatterbox_turbo() -> EndpointDescriptor {
    let larger = chatterbox();
    EndpointDescriptor {
        id: EndpointId("fal-ai/chatterbox/text-to-speech/turbo".to_owned()),
        model: ModelId("chatterbox-turbo".to_owned()),
        // Nobody rates it. The publisher has it speak as well as the larger one
        // from fewer steps, which isn't to go before one that people rated.
        quality: 0.5,
        est_cost_usd: 0.002,
        price: Some(Price::new(
            Usd::from_nanos(20_000_000),
            PriceUnit::ThousandCharacters,
            CHECKED_M5,
        )),
        limits: Limits {
            speech: SpeechLimits {
                reference_lengths: ReferenceLengths {
                    shortest: Rational::new(51, 10).ok(),
                    longest: Some(Rational::whole(10)),
                    shortest_together: None,
                },
                ..larger.limits.speech
            },
            ..Limits::default()
        },
        ..larger
    }
}

/// <https://fal.ai/models/fal-ai/chatterbox/text-to-speech/api> and
/// <https://fal.ai/models/fal-ai/chatterbox/text-to-speech/turbo/api>. Without a
/// recording either speaks in a voice of fal's own, which nobody asked for.
fn chatterbox_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToSpeech {
        text, voice, seed, ..
    } = request
    else {
        return Err(not_offered(request));
    };
    if !matches!(voice, VoiceSource::References(sounds) if sounds.len() == 1) {
        return Err(ProviderError::Unsupported {
            reason: "it speaks like somebody in one recording".to_owned(),
        });
    }
    // "Set to 0 for random seed", and the publisher's takes 32 bits of it.
    let seed = match *seed as u32 {
        0 => u32::MAX,
        seed => seed,
    };
    Ok(json!({ "text": text, "seed": seed }))
}

/// Stable Audio 2.5 by Stability AI.
///
/// - Price: <https://fal.ai/models/fal-ai/stable-audio-25/text-to-audio> says
///   "$0.2" for the billing unit "audios".
/// - Limits: its `/api` page takes whole seconds, "1-190". Without them it makes
///   190.
/// - It doesn't say that nobody sings in what it makes.
/// - Use: fal's registry has it as "commercial".
/// - Seed: it takes one, and says nothing of what the same one gives.
/// - Text: no page says how long it may be.
///
/// Read 2027-01-01.
fn stable_audio() -> EndpointDescriptor {
    EndpointDescriptor {
        // Rated 981 for music without a voice.
        quality: 0.47,
        est_cost_usd: 0.2,
        price: Some(Price::new(
            Usd::from_nanos(200_000_000),
            PriceUnit::Job,
            CHECKED_M5,
        )),
        limits: Limits {
            durations: Durations::Between {
                min: Rational::whole(1),
                max: Rational::whole(190),
                step: Some(Rational::whole(1)),
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        takes_seed: true,
        ..EndpointDescriptor::new(
            "fal-ai/stable-audio-25/text-to-audio",
            FAL,
            "stable-audio-2.5",
            "2.5",
            &[Capability::TextToMusic],
        )
    }
}

/// <https://fal.ai/models/fal-ai/stable-audio-25/text-to-audio/api>.
fn stable_audio_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::TextToMusic {
        prompt,
        duration,
        instrumental,
        seed,
    } = request
    else {
        return Err(not_offered(request));
    };
    if *instrumental {
        return Err(ProviderError::Unsupported {
            reason: "it can't promise that nobody sings".to_owned(),
        });
    }
    let mut input = json!({ "prompt": prompt, "seed": seed });
    if let Some(duration) = duration {
        if duration.den() != 1 {
            return Err(ProviderError::Unsupported {
                reason: format!("it makes whole seconds, not {duration} of them"),
            });
        }
        input["seconds_total"] = duration.num().into();
    }
    Ok(input)
}

/// SFX 2.1 by Mirelo, which makes the sound that goes with a video, in stereo.
///
/// - Price: <https://fal.ai/models/mirelo-ai/sfx2.1/video-to-audio> says "$0.020
///   per second of generated audio, per sample".
/// - Limits: its `/api` page makes "from 1 s to 600 s, clamped to the video's
///   length", and takes a text of 2000 characters.
/// - Use: fal's registry has it as "commercial".
/// - Seed: it takes one, and says nothing of what the same one gives.
///
/// MMAudio, which does the same, is not here: its weights are for no commercial
/// use.
///
/// Read 2027-01-01.
fn mirelo() -> EndpointDescriptor {
    EndpointDescriptor {
        // Nobody rates it, and it is the only one for this.
        quality: 0.5,
        // Ten seconds.
        est_cost_usd: 0.2,
        price: Some(Price::new(
            Usd::from_nanos(20_000_000),
            PriceUnit::StartedSecond,
            CHECKED_M5,
        )),
        limits: Limits {
            inputs: vec![MediaKind::Video],
            durations: Durations::Between {
                min: Rational::whole(1),
                max: Rational::whole(600),
                step: None,
            },
            speech: SpeechLimits {
                longest_text: Some(2000),
                ..SpeechLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(VIDEO_TERMS.to_owned()),
        takes_seed: true,
        ..EndpointDescriptor::new(
            "mirelo-ai/sfx2.1/video-to-audio",
            FAL,
            "mirelo-sfx-2.1",
            "2.1",
            &[Capability::VideoToAudio],
        )
    }
}

/// <https://fal.ai/models/mirelo-ai/sfx2.1/video-to-audio/api>. It would keep
/// what is said in the video, but the copy it gets has no sound. Left alone it
/// makes two sounds, and only ten seconds of them.
fn mirelo_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let JobRequest::VideoToAudio {
        video,
        prompt,
        seed,
    } = request
    else {
        return Err(not_offered(request));
    };
    let MediaSpec::Video(video) = &video.spec else {
        return Err(ProviderError::Unsupported {
            reason: "it takes a video".to_owned(),
        });
    };
    let length = video.duration.num() as f64 / f64::from(video.duration.den());
    let mut input = json!({
        "duration": length,
        "num_samples": 1,
        "preserve_speech": false,
        "seed": seed,
    });
    if let Some(prompt) = prompt {
        input["text_prompt"] = prompt.as_str().into();
    }
    Ok(input)
}

/// Lip-sync by sync. labs: sync-3, their newest.
///
/// - Price: <https://fal.ai/models/fal-ai/sync-lipsync/v3> says "$8" for
///   "minutes". It doesn't say how a part of a minute is billed. They themselves
///   bill by the Frame (<https://sync.so/docs/models/sync-3>), so a second counts
///   as a sixtieth, and a started one as a whole one.
/// - Size: "Videos above 4096×2160 are rejected",
///   <https://sync.so/docs/compatibility-and-tips/media-formats-support>.
/// - Length: no page of fal's has a limit.
/// - Use: fal's registry has it as "commercial".
/// - It takes no seed.
///
/// Read 2027-01-01.
fn sync_3() -> EndpointDescriptor {
    EndpointDescriptor {
        // Nobody rates Models for this. sync. labs put it above the
        // one below.
        quality: 0.6,
        // Ten seconds.
        est_cost_usd: 1.34,
        ..sync_labs("fal-ai/sync-lipsync/v3", "sync-3", Usd::from_cents(800))
    }
}

/// lipsync-2 by sync. labs, which makes faces of 512 by 512 pixels. What the
/// same Endpoint has as `lipsync-2-pro` costs "roughly 1.67 times as much", which
/// is no price to go by, so it isn't offered.
///
/// <https://fal.ai/models/fal-ai/sync-lipsync/v2>: "$3 per minute of video". The
/// rest is as for [`sync_3`].
fn lipsync_2() -> EndpointDescriptor {
    EndpointDescriptor {
        quality: 0.5,
        est_cost_usd: 0.5,
        ..sync_labs("fal-ai/sync-lipsync/v2", "lipsync-2", Usd::from_cents(300))
    }
}

fn sync_labs(id: &str, model: &str, a_minute: Usd) -> EndpointDescriptor {
    EndpointDescriptor {
        price: Some(Price::new(
            a_minute,
            PriceUnit::MinuteByStartedSecond,
            CHECKED_M5,
        )),
        limits: Limits {
            picture: PictureLimits {
                sides: Some(SideRange {
                    fewest: 1,
                    most: 4096,
                }),
                shorter_side: Some(2160),
                ..PictureLimits::default()
            },
            ..Limits::default()
        },
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(SPOKEN_TERMS.to_owned()),
        ..EndpointDescriptor::new(id, FAL, model, "2027-01-01", &[Capability::LipSync])
    }
}

/// <https://fal.ai/models/fal-ai/sync-lipsync/v3/api>. The sound is as long as the
/// video already. Should they still differ by a part of a Frame, `silence` is the
/// only mode that neither cuts nor stretches either:
/// <https://sync.so/docs/developer-guides/sync-mode>.
fn lip_sync_input(request: &JobRequest) -> Result<Value, ProviderError> {
    match request {
        JobRequest::LipSync { .. } => Ok(json!({ "sync_mode": "silence" })),
        _ => Err(not_offered(request)),
    }
}

/// <https://fal.ai/models/fal-ai/sync-lipsync/v2/api>.
fn lipsync_2_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = lip_sync_input(request)?;
    input["model"] = "lipsync-2".into();
    Ok(input)
}

/// OmniHuman 2 by ByteDance, which has whoever is in a picture say what is heard.
///
/// - Price: <https://fal.ai/models/bytedance/omnihuman/v2> says "$0.105" for a
///   "second". Its answer has the "duration of audio input/video output as used
///   for billing", which is no whole number.
/// - Limits: its `/api` page says "Aspect ratio (width/height) between 0.4 and
///   2.5; width and height between 300 and 6000 pixels", and a sound of "between
///   4 and 300 seconds". Compile lets a length be a twentieth of a second past
///   either end, so what is offered is that much less.
/// - Use: fal's registry has it as "commercial".
/// - It takes no seed.
///
/// Read 2027-01-01.
fn omnihuman_2() -> EndpointDescriptor {
    let shape = |width, height| Aspect::new(width, height).expect("a shape has two sides");
    let twentieths = |count| Rational::new(count, 20).expect("twentieths of a second");
    let limits = Limits {
        picture: PictureLimits {
            shapes: Some(ShapeRange {
                narrowest: shape(2, 5),
                widest: shape(5, 2),
            }),
            sides: Some(SideRange {
                fewest: 300,
                most: 6000,
            }),
            shorter_side: None,
        },
        sound: Durations::Between {
            min: twentieths(81),
            max: twentieths(5_999),
            step: None,
        },
        ..Limits::default()
    };
    EndpointDescriptor {
        // Nobody rates Models for this. It is a later version of the one below.
        quality: 0.6,
        // Ten seconds.
        est_cost_usd: 1.05,
        ..omnihuman(
            "bytedance/omnihuman/v2",
            "omnihuman-2",
            Usd::from_nanos(105_000_000),
            limits,
        )
    }
}

/// OmniHuman 1.5, for what is too short for [`omnihuman_2`].
///
/// - Price: <https://fal.ai/models/fal-ai/bytedance/omnihuman/v1.5> says "$0.16"
///   for a "second", and the same of its answer.
/// - Limits: "1080p generation is limited to 30s audio", and that has to be
///   "under 30s", so what is offered ends a tenth before. Its page says nothing
///   of the picture.
/// - The rest is as for [`omnihuman_2`].
fn omnihuman_1_5() -> EndpointDescriptor {
    let limits = Limits {
        sound: Durations::Between {
            min: Rational::ZERO,
            max: Rational::new(299, 10).expect("tenths of a second"),
            step: None,
        },
        ..Limits::default()
    };
    EndpointDescriptor {
        quality: 0.5,
        est_cost_usd: 1.6,
        ..omnihuman(
            "fal-ai/bytedance/omnihuman/v1.5",
            "omnihuman-1.5",
            Usd::from_nanos(160_000_000),
            limits,
        )
    }
}

fn omnihuman(id: &str, model: &str, a_second: Usd, limits: Limits) -> EndpointDescriptor {
    EndpointDescriptor {
        price: Some(Price::new(a_second, PriceUnit::OutputSecond, CHECKED_M5)),
        limits,
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        media_terms: Some(SPOKEN_TERMS.to_owned()),
        ..EndpointDescriptor::new(id, FAL, model, "2027-01-01", &[Capability::TalkingVideo])
    }
}

/// <https://fal.ai/models/bytedance/omnihuman/v2/api>.
fn omnihuman_2_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = json!({});
    if let Some(prompt) = talking_prompt(request)? {
        input["prompt"] = prompt.into();
    }
    Ok(input)
}

/// <https://fal.ai/models/fal-ai/bytedance/omnihuman/v1.5/api>.
fn omnihuman_1_5_input(request: &JobRequest) -> Result<Value, ProviderError> {
    let mut input = json!({ "resolution": "1080p", "turbo_mode": false });
    if let Some(prompt) = talking_prompt(request)? {
        input["prompt"] = prompt.into();
    }
    Ok(input)
}

/// What else is to be seen of whoever talks, if `request` says.
fn talking_prompt(request: &JobRequest) -> Result<Option<&str>, ProviderError> {
    match request {
        JobRequest::TalkingVideo { prompt, .. } => Ok(prompt.as_deref()),
        _ => Err(not_offered(request)),
    }
}

/// What the unit costs at `short_side`, in billionths of a dollar.
fn at(short_side: u32, nanos: u64) -> ResolutionPrice {
    ResolutionPrice {
        resolution: resolution(short_side),
        amount: Usd::from_nanos(nanos),
    }
}

fn resolution(short_side: u32) -> Resolution {
    Resolution::new(short_side).expect("a side of some pixels")
}

/// The videos a Model makes.
struct Videos {
    /// The shapes, as the vendor writes them: 21 to 9 isn't 7 to 3.
    shapes: &'static [(u32, u32)],
    /// By their shorter side, in pixels.
    resolutions: &'static [u32],
    /// The lengths, every `step` seconds from the first.
    seconds: RangeInclusive<i64>,
    step: i64,
    /// In characters.
    longest_prompt: usize,
}

/// One video, in the vendor's words.
struct Asked<'a> {
    /// With the camera in words, as each of these Models takes it.
    prompt: Cow<'a, str>,
    /// Such as `16:9`.
    shape: String,
    /// Such as `720p`.
    resolution: String,
    seconds: i64,
}

impl Videos {
    fn limits(&self) -> Limits {
        let aspect = |&(width, height): &(u32, u32)| {
            Aspect::new(width, height).expect("a shape has two sides")
        };
        Limits {
            aspects: self.shapes.iter().map(aspect).collect(),
            resolutions: self.resolutions.iter().copied().map(resolution).collect(),
            durations: Durations::Between {
                min: Rational::whole(*self.seconds.start()),
                max: Rational::whole(*self.seconds.end()),
                step: Some(Rational::whole(self.step)),
            },
            ..Limits::default()
        }
    }

    /// The video `request` asks for, or why it isn't one of these. Compile
    /// has fitted the request to the limits, so that is rare.
    fn asked<'a>(&self, request: &'a JobRequest) -> Result<Asked<'a>, ProviderError> {
        let (JobRequest::TextToVideo {
            prompt,
            duration,
            frame_size,
            resolution,
            ..
        }
        | JobRequest::ImageToVideo {
            prompt,
            duration,
            frame_size,
            resolution,
            ..
        }) = request
        else {
            return Err(not_offered(request));
        };
        let unsupported = |reason| ProviderError::Unsupported { reason };
        let prompt = camera::in_words(prompt, request);
        self.takes(&prompt)?;
        let (width, height) = (frame_size.width(), frame_size.height());
        let shape = self
            .shape(*frame_size)
            .ok_or_else(|| unsupported(format!("it makes no video of {width}x{height}")))?;
        let resolution = resolution
            .filter(|asked| self.resolutions.contains(&asked.short_side()))
            .ok_or_else(|| unsupported("it makes no video of this resolution".to_owned()))?;
        let seconds = duration.num();
        let offered = duration.den() == 1
            && self.seconds.contains(&seconds)
            && (seconds - self.seconds.start()) % self.step == 0;
        if !offered {
            return Err(unsupported(format!(
                "it makes no video of {duration} seconds"
            )));
        }
        Ok(Asked {
            prompt,
            shape,
            resolution: resolution.to_string(),
            seconds,
        })
    }

    /// Refuses a `prompt` that is too long, with all that is said in it.
    fn takes(&self, prompt: &str) -> Result<(), ProviderError> {
        if prompt.chars().count() <= self.longest_prompt {
            return Ok(());
        }
        let longest = self.longest_prompt;
        Err(ProviderError::Unsupported {
            reason: format!(
                "it takes a prompt of up to {longest} characters, with what it says of the \
                 camera and of Characters"
            ),
        })
    }

    fn shape(&self, size: Format) -> Option<String> {
        let mut shapes = self.shapes.iter();
        let (width, height) =
            shapes.find(|(w, h)| Aspect::new(*w, *h).is_some_and(|aspect| aspect.is_of(size)))?;
        Some(format!("{width}:{height}"))
    }
}

pub(super) fn not_offered(request: &JobRequest) -> ProviderError {
    ProviderError::Unsupported {
        reason: format!("it does not offer {}", request.capability()),
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{
        BlobHash, CameraMove, CameraPath, CharacterImages, ControlMap, EditRate, ImageSpec,
        MediaRef, MediaSpec,
    };

    use super::*;

    fn still(width: u32, height: u32) -> JobRequest {
        JobRequest::TextToImage {
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".to_owned(),
            frame_size: Format::new(width, height).unwrap(),
            resolution: None,
            seed: 7,
        }
    }

    #[test]
    fn every_endpoint_is_fals_and_says_what_it_costs_and_allows() {
        for model in MODELS {
            let endpoint = (model.endpoint)();
            let id = &endpoint.id;

            assert_eq!(endpoint.provider.0, FAL, "{id}");
            assert!(endpoint.price.is_some(), "{id}");
            assert!(endpoint.est_cost_usd > 0.0, "{id}");
            assert!((0.01..1.0).contains(&endpoint.quality), "{id}");
            assert!(model.listed.amount > Usd::default(), "{id}");
            assert!(endpoint.output_rights.is_some(), "{id}");
            assert!(endpoint.usage_terms.is_some(), "{id}");
            assert!(!endpoint.local, "{id}");
            let (inputs, frames) = match model.takes {
                Takes::Words => (vec![], None),
                // A Control Map is no input of the kind that counts here.
                Takes::Picture { .. } if endpoint.limits.controls.needed => (vec![], None),
                Takes::Picture { .. } => (vec![MediaKind::Image], None),
                Takes::Several { .. } => {
                    assert!(endpoint.media_terms.is_some(), "{id}");
                    let of = |kind, capability| endpoint.offers(capability).then_some(kind);
                    let kinds = [
                        of(MediaKind::Image, Capability::ImageToVideo),
                        of(MediaKind::Video, Capability::VideoToAudio),
                    ];
                    (kinds.into_iter().flatten().collect(), None)
                }
                Takes::VideoToMap { frames, .. } => (vec![MediaKind::Video], Some(frames)),
            };
            let takes_media = !matches!(model.takes, Takes::Words);
            assert_eq!(endpoint.media_terms.is_some(), takes_media, "{id}");
            assert_eq!(endpoint.limits.inputs, inputs, "{id}");
            assert_eq!(endpoint.limits.source_frames, frames, "{id}");
            // One price for all units, or what they came to isn't known.
            let price = endpoint.price.unwrap();
            assert!(
                !model.bills_by_price || price.by_resolution.is_empty(),
                "{id}"
            );
        }
    }

    /// What #121 asks for: a choice of prices for whatever a Shot begins with,
    /// and nothing that retires within 90 days of 2026-12-31.
    #[test]
    fn there_is_a_dear_and_a_cheap_model_for_each_capability_and_none_retires_soon() {
        let endpoints: Vec<_> = MODELS.iter().map(|model| (model.endpoint)()).collect();
        for (capability, resolution) in [
            (Capability::TextToImage, 1920),
            (Capability::ImageToVideo, 720),
            (Capability::TextToVideo, 720),
        ] {
            let made = studio_core::Extent {
                frame_size: Format::new(1080, 1920).ok(),
                duration: Some(Rational::whole(4)),
                ..Default::default()
            };
            let offering = (endpoints.iter())
                .filter(|e| e.offers(capability))
                .filter(|e| !e.limits.characters.needed && !e.limits.controls.needed);
            let price = |e: &EndpointDescriptor| {
                let price = e.price.as_ref().unwrap();
                price.estimate(&made, Resolution::new(resolution)).usd
            };
            let (best, others): (Vec<_>, Vec<_>) = offering.partition(|e| e.quality > 0.5);

            assert_eq!(best.len(), 1, "{capability}");
            assert!(!others.is_empty(), "{capability}");
            assert!(
                others.iter().all(|e| price(e) < price(best[0])),
                "{capability}"
            );
        }
        let soon = Date::new(2027, 3, 31).unwrap();
        for endpoint in endpoints {
            let on = endpoint.retirement.map(|retirement| retirement.on);
            assert!(on.is_none_or(|on| on > soon), "{}", endpoint.id);
        }
    }

    fn video(seconds: Rational, size: (u32, u32), short_side: u32) -> JobRequest {
        JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".to_owned(),
            duration: seconds,
            frame_size: Format::new(size.0, size.1).unwrap(),
            resolution: Resolution::new(short_side),
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 7,
        }
    }

    /// `video`, made from a picture.
    fn animated(video: JobRequest) -> JobRequest {
        let JobRequest::TextToVideo {
            prompt,
            duration,
            frame_size,
            resolution,
            rate,
            camera,
            seed,
            ..
        } = video
        else {
            unreachable!("{video:?}");
        };
        JobRequest::ImageToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            first_image: MediaRef {
                blob: BlobHash::of(b"a picture"),
                spec: MediaSpec::Image(ImageSpec {
                    width: 1280,
                    height: 720,
                    codec: "png".to_owned(),
                }),
            },
            prompt,
            duration,
            frame_size,
            resolution,
            rate,
            camera,
            seed,
        }
    }

    /// `request`, steered by a map of `kind` that is `spec`.
    fn steered(
        mut request: JobRequest,
        kind: ControlKind,
        spec: MediaSpec,
        strength: f64,
    ) -> JobRequest {
        let map = ControlMap {
            kind,
            media: MediaRef {
                blob: BlobHash::of(b"map"),
                spec,
            },
            strength: Millionths::new(strength),
        };
        match &mut request {
            JobRequest::TextToImage { controls, .. }
            | JobRequest::TextToVideo { controls, .. }
            | JobRequest::ImageToVideo { controls, .. } => *controls = vec![map],
            other => unreachable!("{other:?}"),
        }
        request
    }

    fn a_picture() -> MediaSpec {
        MediaSpec::Image(ImageSpec {
            width: 1280,
            height: 720,
            codec: "png".to_owned(),
        })
    }

    #[test]
    fn a_still_is_steered_as_strongly_as_asked_and_by_the_map_as_it_is() {
        for kind in ControlKind::ALL {
            let request = steered(still(1280, 720), kind, a_picture(), 0.5);
            let input = json!({
                "prompt": "A lighthouse at dusk",
                "image_size": { "width": 1280, "height": 720 },
                "seed": 7,
                "num_images": 1,
                "output_format": "png",
                "enable_prompt_expansion": false,
                "control_scale": 0.5,
                "preprocess": "none",
            });
            assert_eq!(z_image_controlled_input(&request), Ok(input), "{kind}");
        }
        assert!(z_image_controlled_input(&still(1280, 720)).is_err());
    }

    /// `length` seconds at 24 a second, steered by a depth map.
    fn restyled(length: Rational) -> JobRequest {
        let film = video(length, (1280, 720), 720);
        steered(film, ControlKind::Depth, a_picture(), 1.0)
    }

    #[test]
    fn ltx_makes_as_many_frames_as_it_says_and_no_others() {
        let frames = |count| Rational::new(count, 24).unwrap();
        for count in [9, 97, 481] {
            let input = ltx_input(&restyled(frames(count))).unwrap();
            assert_eq!(input["num_frames"], count);
            assert_eq!(input["fps"], 24.0);
            assert_eq!(input["video_strength"], 1.0);
        }
        for count in [1, 96, 489] {
            assert!(ltx_input(&restyled(frames(count))).is_err(), "{count}");
        }
        assert!(ltx_input(&restyled(Rational::new(97, 25).unwrap())).is_err());
        let free = video(frames(97), (1280, 720), 720);
        assert!(ltx_input(&free).is_err(), "it has nothing to follow");
    }

    #[test]
    fn ltx_is_told_the_first_move_it_has_a_name_for() {
        use MoveDirection as Go;
        let told = |directions: &[Go]| {
            let moves = directions.iter().map(|&direction| CameraMove {
                direction,
                amount: Millionths::new(1.5).unwrap(),
                start: Rational::ZERO,
                end: Rational::whole(2),
            });
            let moves: Vec<_> = moves.collect();
            let mut request = restyled(Rational::new(97, 24).unwrap());
            if let JobRequest::TextToVideo { camera, .. } = &mut request {
                *camera = Some(CameraPath::default().with_moves(&moves).unwrap());
            }
            let input = ltx_input(&request).unwrap();
            assert_eq!(input["prompt"], "A lighthouse at dusk");
            input["camera_lora"].as_str().unwrap().to_owned()
        };
        for (direction, name) in [
            (Go::DollyIn, "dolly_in"),
            (Go::DollyOut, "dolly_out"),
            (Go::TruckLeft, "dolly_left"),
            (Go::TruckRight, "dolly_right"),
            (Go::PedestalUp, "jib_up"),
            (Go::PedestalDown, "jib_down"),
        ] {
            assert_eq!(told(&[direction]), name);
        }
        for unnamed in [Go::PanLeft, Go::TiltUp, Go::RollClockwise, Go::ZoomIn] {
            assert_eq!(told(&[unnamed]), "none", "{unnamed:?}");
        }
        assert_eq!(told(&[Go::PanLeft, Go::DollyIn]), "dolly_in");
        assert_eq!(told(&[]), "none", "a camera that never moves");
    }

    /// What #209 asks for: Characters in stills and in videos of either
    /// kind, those from text alone at different prices.
    #[test]
    fn characters_can_be_in_whatever_is_made() {
        let endpoints: Vec<_> = MODELS.iter().map(|model| (model.endpoint)()).collect();
        let prices = |capability| {
            let offering =
                (endpoints.iter()).filter(|e| e.offers(capability) && e.limits.characters.most > 0);
            let prices = offering.map(|e| e.price.as_ref().unwrap().amount);
            prices.collect::<std::collections::BTreeSet<_>>()
        };
        assert!(!prices(Capability::TextToImage).is_empty());
        assert!(!prices(Capability::ImageToVideo).is_empty());
        assert!(prices(Capability::TextToVideo).len() >= 2);
    }

    /// `request`, showing these Characters by so many images each.
    fn showing(mut request: JobRequest, shown: &[(&str, u8)]) -> JobRequest {
        let picture = |name: &str, index: u8| MediaRef {
            blob: BlobHash::of(format!("{name} {index}").as_bytes()),
            spec: MediaSpec::Image(ImageSpec {
                width: 400,
                height: 300,
                codec: "png".to_owned(),
            }),
        };
        let shown = shown.iter().map(|&(name, images)| CharacterImages {
            name: name.to_owned(),
            images: (0..images).map(|index| picture(name, index)).collect(),
        });
        match &mut request {
            JobRequest::TextToImage { characters, .. }
            | JobRequest::TextToVideo { characters, .. }
            | JobRequest::ImageToVideo { characters, .. } => *characters = shown.collect(),
            other => unreachable!("{other:?}"),
        }
        request
    }

    fn links(count: usize) -> Vec<String> {
        (1..=count).map(|n| format!("https://{n}")).collect()
    }

    #[test]
    fn each_character_is_an_element_beside_the_first_image() {
        let film = video(Rational::whole(5), (1280, 720), 720);
        let shown = [("Ana", 2), ("Bo", 3)];
        let mut elements = json!({ "elements": [
            { "frontal_image_url": "https://1", "reference_image_urls": ["https://2"] },
            {
                "frontal_image_url": "https://3",
                "reference_image_urls": ["https://4", "https://5"],
            },
        ]});
        let mut input = json!({});
        place_elements(&showing(film.clone(), &shown), links(5), &mut input);
        assert_eq!(input, elements);

        elements["start_image_url"] = "https://0".into();
        let mut all = vec!["https://0".to_owned()];
        all.extend(links(5));
        let mut input = json!({});
        place_elements(&showing(animated(film), &shown), all, &mut input);
        assert_eq!(input, elements);
    }

    #[test]
    fn a_character_is_named_in_the_vendors_words_before_the_prompt() {
        let film = showing(
            video(Rational::whole(5), (3840, 2160), 2160),
            &[("Ana", 2), ("Bo", 2)],
        );
        let kling = json!({
            "prompt": "@Element1 shows Ana. @Element2 shows Bo.\nA lighthouse at dusk",
            "aspect_ratio": "16:9",
            "duration": 5,
            "resolution": "4k",
        });
        assert_eq!(kling_input(&film), Ok(kling));
        assert!(kling_flash_input(&film).is_err(), "it makes 720p only");

        let film = showing(
            video(Rational::whole(5), (1280, 720), 720),
            &[("Ana", 2), ("Bo", 1)],
        );
        let named = "Image 1 and Image 2 show Ana. Image 3 shows Bo.\nA lighthouse at dusk";
        assert_eq!(wan_from_references_input(&film).unwrap()["prompt"], named);
        assert!(wan_from_references_input(&animated(film)).is_err());

        let picture = showing(still(2048, 2048), &[("Ana", 2), ("Bo", 1)]);
        let input = seedream_edit_input(&picture).unwrap();
        let named = "Figure 1 and Figure 2 show Ana. Figure 3 shows Bo.\nA lighthouse at dusk";
        assert_eq!(input["prompt"], named);
        assert_eq!(input["num_images"], 1);
    }

    #[test]
    fn a_model_for_references_makes_nothing_without_any_or_with_odd_ones() {
        let film = video(Rational::whole(5), (1280, 720), 720);
        assert!(kling_input(&film).is_err());
        assert!(wan_from_references_input(&film).is_err());
        assert!(seedream_edit_input(&still(2048, 2048)).is_err());

        let of = |width, height| {
            MediaSpec::Image(ImageSpec {
                width,
                height,
                codec: "png".to_owned(),
            })
        };
        for size in [(300, 300), (300, 750), (750, 300), (4000, 3000)] {
            assert!(kling_takes(&of(size.0, size.1)).is_ok(), "{size:?}");
        }
        for size in [(299, 400), (400, 299), (300, 751), (751, 300)] {
            assert!(kling_takes(&of(size.0, size.1)).is_err(), "{size:?}");
        }
    }

    /// The sound would cost more than the estimate says.
    #[test]
    fn a_video_is_asked_for_in_the_vendors_words_and_without_sound() {
        let vertical = video(Rational::whole(6), (1080, 1920), 1080);
        let veo = json!({
            "prompt": "A lighthouse at dusk",
            "aspect_ratio": "9:16",
            "duration": "6s",
            "resolution": "1080p",
            "generate_audio": false,
            "auto_fix": false,
            "seed": 7,
        });
        assert_eq!(veo_lite_input(&vertical), Ok(veo.clone()));
        assert_eq!(veo_lite_input(&animated(vertical)), Ok(veo));

        let wide = video(Rational::whole(1), (1120, 480), 480);
        let grok = json!({
            "prompt": "A lighthouse at dusk",
            "aspect_ratio": "21:9",
            "duration": 1,
            "resolution": "480p",
            "generate_audio": false,
        });
        assert_eq!(grok_lite_input(&wide), Ok(grok));

        let mut long = video(Rational::whole(30), (720, 960), 720);
        if let JobRequest::TextToVideo { seed, .. } = &mut long {
            *seed = (1 << 31) + 7;
        }
        let wan = json!({
            "prompt": "A lighthouse at dusk",
            "aspect_ratio": "3:4",
            "duration": 30,
            "resolution": "720p",
            "audio": false,
            "seed": 7,
        });
        assert_eq!(wan_input(&long), Ok(wan.clone()));
        assert_eq!(wan_input(&animated(long)), Ok(wan));
    }

    /// The prices of fal's own examples, and of the dearest video of each.
    #[test]
    fn a_video_is_estimated_at_the_price_of_its_resolution() {
        let cost = |endpoint: EndpointDescriptor, seconds, short_side| {
            let made = studio_core::Extent {
                duration: Some(Rational::whole(seconds)),
                ..Default::default()
            };
            let price = endpoint.price.unwrap();
            let estimate = price.estimate(&made, Resolution::new(short_side));
            assert!(!estimate.minimum);
            estimate.usd
        };
        let cents = Usd::from_cents;

        assert_eq!(cost(veo_lite_from_text(), 4, 720), cents(12));
        assert_eq!(cost(veo_lite_from_image(), 8, 1080), cents(40));
        assert_eq!(cost(grok_lite(), 5, 480), cents(10));
        assert_eq!(cost(grok_lite(), 6, 720), cents(18));
        assert_eq!(cost(grok_lite(), 15, 1080), cents(210));
        assert_eq!(cost(wan_from_text(), 5, 720), cents(50));
        assert_eq!(cost(wan_from_image(), 2, 480), cents(10));
        assert_eq!(cost(wan_from_text(), 30, 1080), cents(600));
        assert_eq!(cost(wan_from_references(), 5, 720), cents(50));
        assert_eq!(cost(kling(), 5, 2160), Usd::from_nanos(2_745_000_000));
        assert_eq!(cost(kling(), 5, 1080), Usd::from_nanos(1_175_000_000));
        assert_eq!(cost(kling_flash(), 10, 720), cents(94));
    }

    /// The Large Model, fal's default, has other rights.
    #[test]
    fn a_map_is_asked_of_the_small_model_in_greys_and_priced_by_started_seconds() {
        let request = JobRequest::DepthEstimation {
            media: MediaRef {
                blob: BlobHash::of(b"a video"),
                spec: MediaSpec::Image(ImageSpec {
                    width: 1280,
                    height: 720,
                    codec: "png".to_owned(),
                }),
            },
        };

        let input = video_depth_input(&request).unwrap();
        assert_eq!(input["model"], "VDA-Small");
        assert_eq!(input["colormap"], "grayscale");
        assert!(video_depth_input(&still(1280, 720)).is_err());

        let of = |num, den| studio_core::Extent {
            duration: Some(Rational::new(num, den).unwrap()),
            ..Default::default()
        };
        let price = video_depth().price.unwrap();
        // fal's own example has 145 Frames at 24 a second.
        assert_eq!(price.estimate(&of(145, 24), None).usd, Usd::from_cents(28));
        assert_eq!(price.estimate(&of(6, 1), None).usd, Usd::from_cents(24));
    }

    #[test]
    fn a_video_no_model_makes_is_refused_before_it_is_sent() {
        let whole = Rational::whole;
        let hd = (1280, 720);
        for request in [
            video(whole(5), hd, 720),
            video(whole(10), hd, 720),
            video(Rational::new(9, 2).unwrap(), hd, 720),
            video(whole(4), (1024, 768), 720),
            video(whole(4), hd, 480),
        ] {
            let refused = veo_lite_input(&request);
            assert!(
                matches!(refused, Err(ProviderError::Unsupported { .. })),
                "{request:?}"
            );
        }
        let mut wordy = video(whole(4), hd, 720);
        if let JobRequest::TextToVideo { prompt, .. } = &mut wordy {
            *prompt = "é".repeat(4_097);
        }
        assert!(veo_lite_input(&wordy).is_ok());
        assert!(grok_lite_input(&wordy).is_err());
        assert!(grok_lite_input(&animated(video(whole(4), hd, 720))).is_err());
        assert!(grok_lite_input(&still(1280, 720)).is_err());
    }

    #[test]
    fn a_still_is_asked_for_at_its_exact_size_with_nothing_that_costs_extra() {
        let input = z_image_turbo_input(&still(1080, 1920)).unwrap();

        assert_eq!(
            input,
            json!({
                "prompt": "A lighthouse at dusk",
                "image_size": { "width": 1080, "height": 1920 },
                "seed": 7,
                "num_images": 1,
                "output_format": "png",
                "enable_prompt_expansion": false,
            })
        );
        let input = seedream_input(&still(1920, 3413)).unwrap();
        assert_eq!(
            input,
            json!({
                "prompt": "A lighthouse at dusk",
                "image_size": { "width": 1920, "height": 3413 },
                "seed": 7,
                "num_images": 1,
                "max_images": 1,
            })
        );
    }

    #[test]
    fn every_still_that_fits_seedreams_limits_is_one_it_makes() {
        let limits = seedream().limits;
        for aspect in &limits.aspects {
            for resolution in &limits.resolutions {
                let short = resolution.short_side();
                let (w, h) = (aspect.width(), aspect.height());
                let long = |a: u32, b: u32| (short * a + b / 2) / b;
                let size = if w < h {
                    (short, long(h, w))
                } else {
                    (long(w, h), short)
                };
                assert!(seedream_input(&still(size.0, size.1)).is_ok(), "{size:?}");
                assert!(size.0 * size.1 >= 2560 * 1440, "{size:?}");
            }
        }
        assert!(seedream_input(&still(1080, 1920)).is_err());
    }

    #[test]
    fn what_a_model_cannot_make_is_refused_before_it_is_sent() {
        let video = JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".to_owned(),
            duration: Rational::whole(4),
            frame_size: Format::new(1080, 1920).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 7,
        };

        assert!(z_image_turbo_input(&still(2048, 2048)).is_ok());
        for request in [still(3840, 2160), video] {
            let refused = z_image_turbo_input(&request);
            assert!(
                matches!(refused, Err(ProviderError::Unsupported { .. })),
                "{refused:?}"
            );
        }
    }
}
