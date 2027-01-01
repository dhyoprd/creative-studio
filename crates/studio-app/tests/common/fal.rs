//! fal's adapter against a server on this machine that stands in for fal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use studio_core::{
    CharacterImages, ColorMeta, ColorRange, ControlKind, ControlMap, EditRate, Format, Frame,
    JobRequest, KeyReader, MediaWriter, Millionths, PixelFormat, Provider, ProviderId, ProviderKey,
    Rational, Resolution, SecretError, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::loopback::{Asked, Body, Exchange, Loopback, Recording, Reply};

use super::jobs::{Workspace, media, no_weights};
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
/// Its Endpoint for the depth maps of videos.
pub const DEPTH_ENDPOINT: &str = "fal-ai/depth-anything-video";
/// Its text-to-image Endpoint for Characters.
pub const CHARACTERS_ENDPOINT: &str = "fal-ai/bytedance/seedream/v4.5/edit";
/// Its Endpoint that makes video of Characters, from an image or from none.
pub const ELEMENTS_ENDPOINT: &str = "kling/v4/reference-to-video";
/// [`ELEMENTS_ENDPOINT`]'s, for less.
pub const CHEAPER_ELEMENTS_ENDPOINT: &str = "kling/v4/flash/reference-to-video";
/// Its Endpoint that makes video of Characters from text alone.
pub const REFERENCES_ENDPOINT: &str = "alibaba/wan-3.0/reference-to-video";
/// Its image-to-video Endpoint that follows a camera's path.
pub const CAMERA_ENDPOINT: &str = "minimax/h3-max/camera-controls";
/// Its text-to-image Endpoint for a Control Map.
pub const CONTROLLED_ENDPOINT: &str = "fal-ai/z-image/turbo/controlnet";
/// Its Endpoint that makes video by a Control Map.
pub const RESTYLE_ENDPOINT: &str = "fal-ai/ltx-2.3-22b/distilled/reference-video-to-video";
/// Its Endpoint that speaks like somebody in a recording.
pub const SPEECH_ENDPOINT: &str = "fal-ai/chatterbox/text-to-speech";
/// [`SPEECH_ENDPOINT`]'s, faster and for less.
pub const TURBO_SPEECH_ENDPOINT: &str = "fal-ai/chatterbox/text-to-speech/turbo";
/// Its Endpoint for music.
pub const MUSIC_ENDPOINT: &str = "fal-ai/stable-audio-25/text-to-audio";
/// Its Endpoint for the sound that goes with a video.
pub const FOLEY_ENDPOINT: &str = "mirelo-ai/sfx2.1/video-to-audio";
/// Its better Endpoint for lip-sync.
pub const LIP_SYNC_ENDPOINT: &str = "fal-ai/sync-lipsync/v3";
/// Its Endpoint for lip-sync that costs less.
pub const CHEAPER_LIP_SYNC_ENDPOINT: &str = "fal-ai/sync-lipsync/v2";
/// Its Endpoint that has somebody in a picture talk.
pub const TALKING_ENDPOINT: &str = "bytedance/omnihuman/v2";
/// [`TALKING_ENDPOINT`]'s, for short lines.
pub const SHORT_TALKING_ENDPOINT: &str = "fal-ai/bytedance/omnihuman/v1.5";
/// Its Endpoint that makes video by a sound.
pub const DRIVEN_ENDPOINT: &str = "fal-ai/ltx-2.3-22b/distilled/audio-to-video";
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
    let devices = Devices::cpu_only();
    studio_ml::providers(config, Arc::new(OneKey(key)), no_weights(config), devices)
        .into_iter()
        .find(|provider| provider.id().0 == studio_ml::FAL)
        .expect("fal's adapter")
}

/// A request for a still, as the recordings have them.
pub fn still(prompt: &str, seed: u64) -> JobRequest {
    JobRequest::TextToImage {
        controls: Vec::new(),
        characters: Vec::new(),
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
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        prompt: prompt.to_owned(),
        duration: Rational::whole(1),
        frame_size: Format::new(853, 480).unwrap(),
        resolution: Resolution::new(480),
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed: 0,
    }
}

/// A request to animate `picture` for four seconds, as the recordings have
/// them.
pub fn animation(picture: &Path, prompt: &str, seed: u64) -> JobRequest {
    JobRequest::ImageToVideo {
        audio: None,
        controls: Vec::new(),
        characters: Vec::new(),
        first_image: media(picture),
        prompt: prompt.to_owned(),
        duration: Rational::whole(4),
        frame_size: Format::new(1280, 720).unwrap(),
        resolution: Resolution::new(720),
        rate: EditRate::new(24, 1).unwrap(),
        camera: None,
        seed,
    }
}

/// The video of `fal/video_mapped`: a second of 24 Frames, of 64 by 48 pixels.
pub fn footage() -> PathBuf {
    media_fixture("counter-vp9.webm")
}

fn media_fixture(name: &str) -> PathBuf {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
    fixtures.join(name)
}

/// A request for the depth map of `video`.
pub fn depth_of(video: &Path) -> JobRequest {
    JobRequest::DepthEstimation {
        media: media(video),
    }
}

/// What an Endpoint makes of a video, where requests differ in nothing else. So
/// fal's server here has to have most of the videos already.
pub struct OfVideos {
    pub hosts: Loopback,
    /// With the file of the links to those videos.
    pub config: ProvidersConfig,
    /// [`footage`], which is uploaded, and one video for each submission in
    /// `fal/maps_more`, in their order.
    pub videos: Vec<PathBuf>,
    pub dir: tempfile::TempDir,
}

/// What is recorded about depth maps, as the answers of `endpoint` to what
/// `request` asks of each video, with the files of that, which is sent as `input` has it with the link
/// to that. `others` are on the server beside the videos.
pub fn of_videos(
    endpoint: &str,
    request: impl Fn(&Path) -> (JobRequest, Vec<PathBuf>),
    input: impl Fn(&str) -> serde_json::Value,
    others: &[Recording],
) -> OfVideos {
    let dir = tempfile::tempdir().unwrap();
    let mut recordings = recordings(["fal/video_mapped", "fal/maps_more"]);
    for recording in &mut recordings {
        answered_by(recording, endpoint);
        for Exchange { request, .. } in &mut recording.exchanges {
            if let Some(Body::Json(asked)) = &mut request.body
                && request.url.ends_with(endpoint)
            {
                *asked = input(asked["video_url"].as_str().unwrap());
            }
        }
    }
    let is_submission = |exchange: &&Exchange| exchange.request.url.ends_with(endpoint);
    let submissions = recordings[1].exchanges.iter().filter(is_submission);
    let submissions: Vec<_> = submissions.cloned().collect();
    let shades = (1..submissions.len() as u8).map(|shade| {
        let file = dir.path().join(format!("{shade}.mkv"));
        grey_video(&file, 40 * shade);
        file
    });
    let mut videos = vec![media_fixture("counter-h264.mp4")];
    videos.extend(shades);

    let config = |port| ProvidersConfig {
        loopback_port: Some(port),
        fal_links_file: Some(dir.path().join("links.json")),
        ..ProvidersConfig::default()
    };
    for (video, mut submission) in videos.iter().zip(submissions) {
        let Some(Body::Json(asked)) = &submission.request.body else {
            panic!("a submission has an input");
        };
        let link = asked["video_url"].as_str().unwrap().to_owned();
        // All that is wanted is the upload before it.
        submission.response.status = 422;
        submission.response.body = None;
        let mut before = recordings[0].clone();
        let first = uploaded_to(&before);
        let json = serde_json::to_string(&before).unwrap();
        before = serde_json::from_str(&json.replace(&first, &link)).unwrap();
        before.exchanges.truncate(2);
        before.exchanges.push(submission);
        let exchanges = others.iter().cloned().chain([before]).collect();
        let (request, files) = request(video);
        upload_only(&config, exchanges, endpoint, &request, &files);
        recordings[1].exchanges.push(file_at(&link, b"a video"));
    }
    let link = uploaded_to(&recordings[0]);
    recordings[1].exchanges.push(file_at(&link, b"a video"));
    videos.insert(0, footage());
    let hosts = Loopback::replay(recordings.into_iter().chain(others.iter().cloned()));
    OfVideos {
        config: config(hosts.port()),
        hosts,
        videos,
        dir,
    }
}

/// Has every submission in `recording` and what comes of it be to `endpoint`.
fn answered_by(recording: &mut Recording, endpoint: &str) {
    let app = |endpoint: &str| {
        let mut parts = endpoint.split('/');
        [parts.next().unwrap(), parts.next().unwrap()].join("/")
    };
    let requests = |endpoint| format!("https://queue.fal.run/{}/requests", app(endpoint));
    let json = serde_json::to_string(recording).unwrap();
    let json = json.replace(&requests(DEPTH_ENDPOINT), &requests(endpoint));
    let at = |endpoint| format!("https://queue.fal.run/{endpoint}\"");
    *recording = serde_json::from_str(&json.replace(&at(DEPTH_ENDPOINT), &at(endpoint))).unwrap();
}

/// Has the adapter upload `files`, those of `request`, and remember the links,
/// on a server that refuses the submission after that.
fn upload_only(
    config: &impl Fn(u16) -> ProvidersConfig,
    exchanges: Vec<Recording>,
    endpoint: &str,
    request: &JobRequest,
    files: &[PathBuf],
) {
    let hosts = Loopback::replay(exchanges);
    let provider = fal_from(&config(hosts.port()), Some(KEY));
    let endpoint = super::local::endpoint(&*provider, endpoint);
    let files = Vec::from_iter(files.iter().map(PathBuf::as_path));
    let workspace = Workspace::with_inputs(&files);
    let submit = || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(provider.submit(&endpoint, request, &workspace.workspace))
    };
    // A test may have a runtime of its own on this thread.
    let submitted = std::thread::scope(|scope| scope.spawn(submit).join().unwrap());
    assert!(submitted.is_err(), "it is refused");
}

/// Writes two Frames of one grey as `file`.
fn grey_video(file: &Path, grey: u8) {
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: 64,
        height: 48,
        frame_rate: Rational::whole(24),
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
    };
    let mut sink = Writer::new().create(file, &encoding).unwrap();
    for index in 0..2 {
        sink.write_frame(&Frame {
            pts: Rational::new(index, 24).unwrap(),
            width: encoding.width,
            height: encoding.height,
            format: encoding.format,
            color: encoding.color,
            data: vec![grey; encoding.format.frame_len(encoding.width, encoding.height)],
        })
        .unwrap();
    }
    sink.finish().unwrap();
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

/// A server that takes `pictures`, uploaded one after another, each once, and
/// has them from then on. With where it has them.
pub fn uploads(pictures: &[Vec<u8>]) -> (Recording, Vec<String>) {
    let mut uploads = Recording::load("fal/picture_animated");
    let link = uploaded_to(&uploads);
    uploads.exchanges.truncate(2);
    let recorded = serde_json::to_string(&uploads).unwrap();
    uploads.exchanges.clear();
    let mut links = Vec::new();
    for (at, picture) in pictures.iter().enumerate() {
        let own = link.replace("scrubbed", &format!("picture{at}"));
        let mut upload: Recording = serde_json::from_str(&recorded.replace(&link, &own)).unwrap();
        upload.exchanges[1].request.body = Body::of(picture);
        uploads.exchanges.append(&mut upload.exchanges);
        uploads.exchanges.push(file_at(&own, picture));
        links.push(own);
    }
    (uploads, links)
}

/// A server that takes a video, or the copy of one, whatever its bytes: no
/// two builds of an encoder write the same. With where it has it.
pub fn upload_of_a_video() -> (Recording, String) {
    let mut upload = Recording::load("fal/video_mapped");
    let link = uploaded_to(&upload);
    upload.exchanges.truncate(2);
    let own = link.replace("scrubbed", "map");
    let recorded = serde_json::to_string(&upload).unwrap();
    let mut upload: Recording = serde_json::from_str(&recorded.replace(&link, &own)).unwrap();
    upload.exchanges.push(file_at(&own, b"a video"));
    (upload, own)
}

/// A server that takes a sound, whatever its bytes. With where it has it.
pub fn upload_of_a_sound() -> (Recording, String) {
    let mut upload = Recording::load("fal/speech_made");
    let link = uploaded_to(&upload);
    upload.exchanges.truncate(2);
    let own = link.replace("scrubbed", "line");
    let recorded = serde_json::to_string(&upload).unwrap();
    let mut upload: Recording = serde_json::from_str(&recorded.replace(&link, &own)).unwrap();
    upload.exchanges.push(file_at(&own, b"a sound"));
    (upload, own)
}

/// Everything recorded about animating a picture, as the answers of `endpoint` to
/// what `input` has it told for a prompt, a seed and the links to [`picture`]
/// and to a sound.
pub fn a_picture_and_a_sound(
    endpoint: &str,
    input: impl Fn(&str, u64, [&str; 2]) -> serde_json::Value,
) -> Vec<Recording> {
    let (pictures, links) = uploads(&[std::fs::read(picture()).unwrap()]);
    let (sound, sound_at) = upload_of_a_sound();
    let mut recordings = recordings(["fal/picture_animated", "fal/animations_more"]);
    recordings[0].exchanges.drain(..2);
    submit_to(&mut recordings, endpoint, |prompt, seed| {
        input(prompt, seed, [&links[0], &sound_at])
    });
    recordings.extend([pictures, sound]);
    recordings
}

/// Everything recorded about speech, as the answers of `endpoint`. One sound is
/// uploaded as a WAV and another as an MP3, each once, and can be found there
/// from then on.
pub fn speeches(endpoint: &str) -> Vec<Recording> {
    let mut recordings = of_one_upload(["fal/speech_made", "fal/speeches_more"]);
    let second = uploaded_to(&recordings[1]);
    recordings[1].exchanges.push(file_at(&second, b"a sound"));
    for recording in &mut recordings {
        speak_on(recording, endpoint);
    }
    recordings
}

/// Everything recorded about the sound that goes with [`footage`], whose copy is
/// uploaded once.
pub fn foleys() -> Vec<Recording> {
    of_one_upload(["fal/foley_made", "fal/foley_more"])
}

/// [`recordings`] of two names, the second of which has Jobs that work from
/// what the first one uploads. That can be found there from then on.
fn of_one_upload(names: [&str; 2]) -> Vec<Recording> {
    let recorded = uploaded_to(&Recording::load(names[0]));
    let mut recordings = recordings(names);
    let link = uploaded_to(&recordings[0]);
    let json = serde_json::to_string(&recordings[1]).unwrap();
    let json = json.replace(&recorded.replace("scrubbed", "scrubbed1"), &link);
    recordings[1] = serde_json::from_str(&json).unwrap();
    recordings[1].exchanges.push(file_at(&link, b"media"));
    recordings
}

/// Has every line in `recording` be spoken by `endpoint`.
pub fn speak_on(recording: &mut Recording, endpoint: &str) {
    let at = |endpoint: &str| format!("https://queue.fal.run/{endpoint}");
    for Exchange { request, .. } in &mut recording.exchanges {
        if request.url == at(SPEECH_ENDPOINT) {
            request.url = at(endpoint);
        }
    }
}

/// `request`, steered by the map of `kind` that `file` is.
pub fn steered(
    mut request: JobRequest,
    kind: ControlKind,
    file: &Path,
    strength: f64,
) -> JobRequest {
    let map = ControlMap {
        kind,
        media: media(file),
        strength: Millionths::new(strength),
    };
    match &mut request {
        JobRequest::TextToVideo { controls, .. }
        | JobRequest::TextToImage { controls, .. }
        | JobRequest::ImageToVideo { controls, .. } => *controls = vec![map],
        other => panic!("{other:?} is steered by nothing"),
    }
    request
}

/// Has every submission in `recordings` be one to `endpoint`, for a Model that
/// nothing is recorded of. `input` is what it should be sent for a prompt and
/// a seed. What is recorded twice for one input, as for a Model that takes no
/// seed, is only there once.
pub fn submit_to(
    recordings: &mut [Recording],
    endpoint: &str,
    input: impl Fn(&str, u64) -> serde_json::Value,
) {
    const QUEUE: &str = "https://queue.fal.run/";
    let app = |endpoint: &str| {
        let mut parts = endpoint.split('/');
        [parts.next().unwrap(), parts.next().unwrap()].join("/")
    };
    let mut inputs = Vec::new();
    for recording in recordings {
        let is_submission = |exchange: &&Exchange| {
            exchange.request.method == "POST" && exchange.request.url.starts_with(QUEUE)
        };
        let submission = recording.exchanges.iter().find(is_submission);
        let recorded = submission.unwrap().request.url.replace(QUEUE, "");
        let requests = |endpoint| format!("{QUEUE}{}/requests", app(endpoint));
        let json = serde_json::to_string(recording).unwrap();
        *recording =
            serde_json::from_str(&json.replace(&requests(&recorded), &requests(endpoint))).unwrap();
        recording.exchanges.retain_mut(|Exchange { request, .. }| {
            if let Some(Body::Json(asked)) = &mut request.body
                && request.url.starts_with(QUEUE)
            {
                request.url = format!("{QUEUE}{endpoint}");
                let seed = asked["seed"].as_u64().unwrap_or_default();
                *asked = input(asked["prompt"].as_str().unwrap(), seed);
                let is_new = !inputs.contains(asked);
                inputs.push(asked.clone());
                return is_new;
            }
            true
        });
    }
}

/// `count` pictures of one grey each, in files in `dir`.
pub fn pictures(dir: &Path, count: u8) -> Vec<PathBuf> {
    let (width, height) = (400, 300);
    let picture = |at: u8| {
        let file = dir.join(format!("picture{at}.png"));
        let grey = Frame {
            pts: Rational::ZERO,
            width,
            height,
            format: PixelFormat::Rgb8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data: vec![40 + 20 * at; PixelFormat::Rgb8.frame_len(width, height)],
        };
        Writer::new().write_still(&file, &grey).unwrap();
        file
    };
    (0..count).map(picture).collect()
}

/// The bytes of each of `files`.
pub fn read_all(files: &[PathBuf]) -> Vec<Vec<u8>> {
    let read = |file: &PathBuf| std::fs::read(file).unwrap();
    files.iter().map(read).collect()
}

/// `request`, showing each of these Characters by the pictures in its files.
pub fn showing(mut request: JobRequest, shown: &[(&str, &[PathBuf])]) -> JobRequest {
    let shown = shown.iter().map(|(name, files)| CharacterImages {
        name: (*name).to_owned(),
        images: files.iter().map(|file| media(file)).collect(),
    });
    match &mut request {
        JobRequest::TextToVideo { characters, .. }
        | JobRequest::TextToImage { characters, .. }
        | JobRequest::ImageToVideo { characters, .. } => *characters = shown.collect(),
        other => panic!("{other:?} shows nobody"),
    }
    request
}

/// `fal/still_made`, and `fal/picture_animated` as it would have been with
/// the still for its picture, by the still's own URL.
pub fn still_and_animation() -> Vec<Recording> {
    let mut recordings = recordings(["fal/still_made", "fal/picture_animated"]);
    let url = fetched_from(&recordings[0]);
    start_from(&mut recordings[1], &url);
    recordings
}

/// Writes a video of Frames that start when `starts` says, in thousandths of a
/// second, and end at `end`. Each is brighter than the one before it.
pub fn write_greys(file: &Path, starts: &[i64], end: i64) {
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Full,
    };
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: 64,
        height: 48,
        frame_rate: Rational::whole(10),
        format: PixelFormat::Rgb8,
        color,
    };
    let sink = Writer::new().create_timed(file, &encoding, at(end));
    let mut sink = sink.unwrap();
    for (index, start) in starts.iter().enumerate() {
        sink.write_frame(&Frame {
            pts: at(*start),
            width: 64,
            height: 48,
            format: PixelFormat::Rgb8,
            color,
            data: vec![grey(index); PixelFormat::Rgb8.frame_len(64, 48)],
        })
        .unwrap();
    }
    sink.finish().unwrap();
}

/// How bright the Frame at `index` of [`write_greys`]'s videos is.
pub fn grey(index: usize) -> u8 {
    40 + 50 * index as u8
}

/// The videos that were uploaded, in order.
pub fn copies(server: &Loopback) -> Vec<Vec<u8>> {
    let requests = server.requests().into_iter();
    let videos =
        requests.filter(|r| r.method == "PUT" && r.header("content-type") == Some("video/webm"));
    videos.map(|upload| upload.body).collect()
}
