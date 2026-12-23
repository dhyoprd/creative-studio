//! The Models this build offers on fal. Each is one entry of [`MODELS`]: what
//! its Endpoint is, and how a request becomes the input fal documents for it.

use serde_json::{Value, json};
use studio_core::{
    Capability, Date, EndpointDescriptor, JobRequest, OutputRights, Price, PriceUnit,
    ProviderError, UsageTerms, Usd,
};

use crate::FAL;

/// One Model on fal.
pub(super) struct Model {
    /// Its Endpoint. The id is fal's own, which is also where to submit. The
    /// price is for the unit fal bills in, as fal reports what a Job cost in
    /// that unit.
    pub endpoint: fn() -> EndpointDescriptor,
    /// The input that asks for `request`, or why the Model can't take it.
    pub input: fn(&JobRequest) -> Result<Value, ProviderError>,
}

pub(super) const MODELS: &[Model] = &[Model {
    endpoint: z_image_turbo,
    input: z_image_turbo_input,
}];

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

fn not_offered(request: &JobRequest) -> ProviderError {
    ProviderError::Unsupported {
        reason: format!("it does not offer {}", request.capability()),
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{EditRate, Format, Rational};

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
        }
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
