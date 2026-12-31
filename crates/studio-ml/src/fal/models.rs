//! The Models this build offers on fal. Each is one entry of [`MODELS`]: what
//! its Endpoint is, and how a request becomes the input fal documents for it.

use std::borrow::Cow;
use std::ops::RangeInclusive;

use serde_json::{Value, json};
use studio_core::{
    Aspect, Capability, Date, Durations, EndpointDescriptor, Format, JobRequest, Limits, MediaKind,
    OutputRights, Price, PriceUnit, ProviderError, Rational, Resolution, ResolutionPrice,
    UsageTerms, Usd,
};

use super::storage::{MEDIA_TERMS, VIDEO_TERMS};
use crate::{FAL, camera};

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
    /// A video to make the depth map of, as [`super::depth`] does.
    VideoToMap {
        /// The field of its input that takes the link to it.
        field: &'static str,
        /// The most Frames it maps.
        frames: u64,
    },
}

pub(super) const MODELS: &[Model] = &[
    Model {
        endpoint: z_image_turbo,
        input: z_image_turbo_input,
        takes: Takes::Words,
        // <https://fal.ai/pricing.md>: "$0.005 per megapixels".
        bills_by_price: true,
        listed: listed(5_000_000, "megapixels"),
    },
    Model {
        endpoint: seedream,
        input: seedream_input,
        takes: Takes::Words,
        // One picture is one unit.
        bills_by_price: true,
        listed: listed(40_000_000, "images"),
    },
    Model {
        endpoint: veo_lite_from_text,
        input: veo_lite_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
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
    },
    Model {
        endpoint: grok_lite,
        input: grok_lite_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(10_000_000, "units"),
    },
    Model {
        endpoint: wan_from_text,
        input: wan_input,
        takes: Takes::Words,
        bills_by_price: false,
        listed: listed(50_000_000, "seconds"),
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
    },
];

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
// <https://artificialanalysis.ai/video/leaderboard/image-to-video>. They are of
// the Models as their vendors serve them, some with sound.
//
// No page of fal's says how long a Model typically takes, so no Endpoint here
// does.

/// The day the pages of the Models below were read.
const CHECKED: Date = Date::new(2026, 12, 24).expect("a day in December");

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
        if prompt.chars().count() > self.longest_prompt {
            let longest = self.longest_prompt;
            return Err(unsupported(format!(
                "it takes a prompt of up to {longest} characters, with what it says of the camera"
            )));
        }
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

    fn shape(&self, size: Format) -> Option<String> {
        let mut shapes = self.shapes.iter();
        let (width, height) =
            shapes.find(|(w, h)| Aspect::new(*w, *h).is_some_and(|aspect| aspect.is_of(size)))?;
        Some(format!("{width}:{height}"))
    }
}

fn not_offered(request: &JobRequest) -> ProviderError {
    ProviderError::Unsupported {
        reason: format!("it does not offer {}", request.capability()),
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{BlobHash, EditRate, ImageSpec, MediaRef, MediaSpec};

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
                Takes::Picture { .. } => (vec![MediaKind::Image], None),
                Takes::VideoToMap { frames, .. } => (vec![MediaKind::Video], Some(frames)),
            };
            assert_eq!(endpoint.media_terms.is_some(), !inputs.is_empty(), "{id}");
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
    /// and nothing that retires within 90 days of 2026-12-24.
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
            let offering = endpoints.iter().filter(|e| e.offers(capability));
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
        let soon = Date::new(2027, 3, 24).unwrap();
        for endpoint in endpoints {
            let on = endpoint.retirement.map(|retirement| retirement.on);
            assert!(on.is_none_or(|on| on > soon), "{}", endpoint.id);
        }
    }

    fn video(seconds: Rational, size: (u32, u32), short_side: u32) -> JobRequest {
        JobRequest::TextToVideo {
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
