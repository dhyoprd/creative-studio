//! fal's adapter against a server on this machine that stands in for fal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_core::{
    EditRate, Format, JobRequest, KeyReader, Provider, ProviderId, ProviderKey, Rational,
    Resolution, SecretError,
};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::loopback::{Asked, Body, Exchange, Recording, Reply};

use super::jobs::{media, no_weights};
use super::secrecy::KEY;

/// Its text-to-image Endpoint.
pub const ENDPOINT: &str = "fal-ai/z-image/turbo";
/// Its other text-to-image Endpoint, which is better and dearer.
pub const BETTER_ENDPOINT: &str = "fal-ai/bytedance/seedream/v4.5/text-to-image";
/// Its text-to-video Endpoint that costs the least.
pub const VIDEO_ENDPOINT: &str = "xai/grok-imagine-video/v1.5/lite/text-to-video";
/// Its image-to-video Endpoint.
pub const ANIMATION_ENDPOINT: &str = "fal-ai/veo3.1/lite/image-to-video";
/// Its other image-to-video Endpoint, which is better and dearer.
pub const BETTER_ANIMATION_ENDPOINT: &str = "alibaba/wan-3.0/image-to-video";
/// The prompt of `fal/still_made`, `fal/video_made` and
/// `fal/picture_animated`.
pub const PROMPT: &str = "A lighthouse at dusk";
/// The size of every recorded still, along both sides.
pub const SIDE: u32 = 256;

/// The recordings of these names, to replay on one server. Each numbers the
/// ids it scrubbed from 1, so here they get numbers of their own: otherwise
/// one's request would be answered from another.
pub fn recordings<const N: usize>(names: [&str; N]) -> Vec<Recording> {
    let apart = |(at, name): (usize, &str)| {
        let json = serde_json::to_string(&Recording::load(name)).unwrap();
        let json = json
            .replace("-4000-8000-0000", &format!("-4000-8000-{at:04}"))
            .replace("scrubbed", &format!("scrubbed{at}"));
        serde_json::from_str(&json).unwrap()
    };
    names.into_iter().enumerate().map(apart).collect()
}

/// A user whose only Provider Key is this one of fal's, if there is one.
struct OneKey(Option<&'static str>);

impl KeyReader for OneKey {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        let key = self.0.filter(|_| provider.0 == studio_ml::FAL);
        Ok(key.map(|key| ProviderKey::parse(key).unwrap()))
    }
}

/// A new instance of the adapter, which takes `port` for every host.
pub fn fal(port: u16) -> Arc<dyn Provider> {
    fal_with(port, Some(KEY))
}

/// [`fal`], for a user who has set `key`.
pub fn fal_with(port: u16, key: Option<&'static str>) -> Arc<dyn Provider> {
    let config = ProvidersConfig {
        loopback_port: Some(port),
        ..ProvidersConfig::default()
    };
    fal_from(&config, key)
}

/// The adapter as `config` has it, for a user who has set `key`.
pub fn fal_from(config: &ProvidersConfig, key: Option<&'static str>) -> Arc<dyn Provider> {
    let (weights, devices) = (no_weights(config), Devices::cpu_only());
    studio_ml::providers(config, Arc::new(OneKey(key)), weights, devices)
        .into_iter()
        .find(|provider| provider.id().0 == studio_ml::FAL)
        .expect("fal's adapter")
}

/// A request for a still, as the recordings have them.
pub fn still(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToImage {
        prompt: prompt.to_owned(),
        frame_size: Format::new(SIDE, SIDE).unwrap(),
        resolution: None,
        seed,
    }
}

/// The picture of `fal/picture_animated`, a drawing of a lighthouse of 1280 by
/// 720 pixels.
pub fn picture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png")
}

/// A request for a second of video, as the recordings have them.
pub fn video(prompt: &str) -> JobRequest {
    JobRequest::TextToVideo {
        prompt: prompt.to_owned(),
        duration: Rational::whole(1),
        frame_size: Format::new(853, 480).unwrap(),
        resolution: Resolution::new(480),
        rate: EditRate::new(24, 1).unwrap(),
        seed: 0,
    }
}

/// A request to animate `picture` for four seconds, as the recordings have
/// them.
pub fn animation(picture: &Path, prompt: &str, seed: u64) -> JobRequest {
    JobRequest::ImageToVideo {
        first_image: media(picture),
        prompt: prompt.to_owned(),
        duration: Rational::whole(4),
        frame_size: Format::new(1280, 720).unwrap(),
        resolution: Resolution::new(720),
        rate: EditRate::new(24, 1).unwrap(),
        seed,
    }
}

/// Where the file that `recording` uploads is from then on.
pub fn uploaded_to(recording: &Recording) -> String {
    let answers = recording.exchanges.iter().map(|e| &e.response.body);
    let mut url = answers.filter_map(|body| match body {
        Some(Body::Json(json)) => json["file_url"].as_str(),
        _ => None,
    });
    url.next().expect("an upload").to_owned()
}

/// Where the first file that `recording` fetches is.
pub fn fetched_from(recording: &Recording) -> String {
    let mut fetched = recording.exchanges.iter().filter(|exchange| {
        exchange.request.method == "GET" && exchange.request.url.contains("fal.media")
    });
    fetched.next().expect("a file").request.url.clone()
}

/// Has every request in `recording` be about `prompt`.
pub fn say(recording: &mut Recording, prompt: &str) {
    for exchange in &mut recording.exchanges {
        if let Some(Body::Json(input)) = &mut exchange.request.body
            && let Some(asked) = input.get_mut("prompt")
        {
            *asked = prompt.into();
        }
    }
}

/// Has every still in `recording` asked for at this size. The answer is the
/// recorded one, whose picture is a square.
pub fn size(recording: &mut Recording, (width, height): (u32, u32)) {
    for exchange in &mut recording.exchanges {
        if let Some(Body::Json(input)) = &mut exchange.request.body
            && let Some(size) = input.get_mut("image_size")
        {
            *size = serde_json::json!({ "width": width, "height": height });
        }
    }
}

/// Has every animation in `recording` start from what is at `url`.
pub fn start_from(recording: &mut Recording, url: &str) {
    for exchange in &mut recording.exchanges {
        if let Some(Body::Json(input)) = &mut exchange.request.body
            && let Some(image) = input.get_mut("image_url")
        {
            *image = url.into();
        }
    }
}

/// A file host that has `bytes` at `url`.
pub fn file_at(url: &str, bytes: &[u8]) -> Exchange {
    Exchange {
        request: Asked {
            method: "GET".to_owned(),
            url: url.to_owned(),
            key_header: None,
            headers: BTreeMap::new(),
            body: None,
        },
        response: Reply {
            status: 200,
            headers: BTreeMap::new(),
            body: Body::of(bytes),
        },
    }
}

/// Everything recorded about animating [`picture`], which is uploaded once
/// and can be found there from then on.
pub fn animations() -> Vec<Recording> {
    let mut recordings = recordings(["fal/picture_animated", "fal/animations_more"]);
    let url = uploaded_to(&recordings[0]);
    start_from(&mut recordings[1], &url);
    let picture = std::fs::read(picture()).unwrap();
    recordings[1].exchanges.push(file_at(&url, &picture));
    recordings
}

/// `fal/still_made`, and `fal/picture_animated` as it would have been with
/// the still for its picture, by the still's own URL.
pub fn still_and_animation() -> Vec<Recording> {
    let mut recordings = recordings(["fal/still_made", "fal/picture_animated"]);
    let url = fetched_from(&recordings[0]);
    start_from(&mut recordings[1], &url);
    recordings
}
