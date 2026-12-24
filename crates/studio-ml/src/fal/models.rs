//! The Models this build offers on fal. Each is one entry of [`MODELS`]: what
//! its Endpoint is, and how a request becomes the input fal documents for it.

use std::ops::RangeInclusive;

use serde_json::{Value, json};
use studio_core::{
    Aspect, Capability, Date, Durations, EndpointDescriptor, Format, JobRequest, Limits, MediaKind,
    OutputRights, Price, PriceUnit, ProviderError, Rational, Resolution, ResolutionPrice,
    UsageTerms, Usd,
};

use super::storage::MEDIA_TERMS;
use crate::FAL;

/// One Model on fal.
pub(super) struct Model {
    /// Its Endpoint. The id is fal's own, which is also where to submit.
    pub endpoint: fn() -> EndpointDescriptor,
    /// The input that asks for `request`, but for its picture, or why the
    /// Model can't take it.
    pub input: fn(&JobRequest) -> Result<Value, ProviderError>,
    /// The picture it works from, if it does.
    pub picture: Option<Picture>,
    /// Whether the units fal says it billed are certainly those of the
    /// Endpoint's price, at one price for all of them. If not, what a Job
    /// cost isn't reported, and it counts as what it was estimated to cost.
    pub bills_by_price: bool,
}

/// How a Model takes a picture.
pub(super) struct Picture {
    /// The field of its input that takes the link to it.
    pub field: &'static str,
    /// The largest one, in bytes.
    pub largest: u64,
}

pub(super) const MODELS: &[Model] = &[
    Model {
        endpoint: z_image_turbo,
        input: z_image_turbo_input,
        picture: None,
        // <https://fal.ai/pricing.md>: "$0.005 per megapixels".
        bills_by_price: true,
    },
    Model {
        endpoint: veo_lite_from_text,
        input: veo_lite_input,
        picture: None,
        bills_by_price: false,
    },
    Model {
        endpoint: veo_lite_from_image,
        input: veo_lite_input,
        picture: Some(Picture {
            field: "image_url",
            // "Input images up to 8MB in size", at the strictest.
            largest: 8_000_000,
        }),
        bills_by_price: false,
    },
    Model {
        endpoint: grok_lite,
        input: grok_lite_input,
        picture: None,
        bills_by_price: false,
    },
];

/// The Model whose Endpoint is `id`.
pub(super) fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| (model.endpoint)().id.0 == id)
}

/// The day the pages of the Models below were read.
const CHECKED: Date = Date::new(2026, 12, 23).expect("a day in December");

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
///
/// Nobody has rated it yet, so its quality is 0: by itself, Routing chooses it
/// over a rated Endpoint only where the cost counts for more.
fn z_image_turbo() -> EndpointDescriptor {
    EndpointDescriptor {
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
///
/// Unrated, as the stills are.
fn veo_lite(id: &str, capability: Capability) -> EndpointDescriptor {
    EndpointDescriptor {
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
    veo_lite("fal-ai/veo3.1/lite", Capability::TextToVideo)
}

fn veo_lite_from_image() -> EndpointDescriptor {
    let mut endpoint = veo_lite(
        "fal-ai/veo3.1/lite/image-to-video",
        Capability::ImageToVideo,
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
///
/// Unrated, as the stills are.
fn grok_lite() -> EndpointDescriptor {
    EndpointDescriptor {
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
    prompt: &'a str,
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
        if prompt.chars().count() > self.longest_prompt {
            let longest = self.longest_prompt;
            return Err(unsupported(format!(
                "it takes a prompt of up to {longest} characters"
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
            assert!(endpoint.output_rights.is_some(), "{id}");
            assert!(endpoint.usage_terms.is_some(), "{id}");
            assert!(!endpoint.local, "{id}");
            let pictured = endpoint.offers(Capability::ImageToVideo);
            assert_eq!(model.picture.is_some(), pictured, "{id}");
            assert_eq!(endpoint.media_terms.is_some(), pictured, "{id}");
            assert_eq!(endpoint.limits.inputs.is_empty(), !pictured, "{id}");
            // One price for all units, or what they came to isn't known.
            let price = endpoint.price.unwrap();
            assert!(
                !model.bills_by_price || price.by_resolution.is_empty(),
                "{id}"
            );
        }
    }

    fn video(seconds: Rational, size: (u32, u32), short_side: u32) -> JobRequest {
        JobRequest::TextToVideo {
            prompt: "A lighthouse at dusk".to_owned(),
            duration: seconds,
            frame_size: Format::new(size.0, size.1).unwrap(),
            resolution: Resolution::new(short_side),
            rate: EditRate::new(24, 1).unwrap(),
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
            seed,
        } = video
        else {
            unreachable!("{video:?}");
        };
        JobRequest::ImageToVideo {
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
    }

    #[test]
    fn what_a_model_cannot_make_is_refused_before_it_is_sent() {
        let video = JobRequest::TextToVideo {
            prompt: "A lighthouse at dusk".to_owned(),
            duration: Rational::whole(4),
            frame_size: Format::new(1080, 1920).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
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
