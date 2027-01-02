//! Records the exchanges with real Providers that the tests replay
//! (`crates/studio-ml/recordings`). Whoever has the keys runs it:
//!
//! ```text
//! FAL_KEY=... ELEVENLABS_API_KEY=... ELEVENLABS_RESTRICTED_KEY=... \
//!     cargo run -p studio-app --example record_exchanges
//! ```
//!
//! `ELEVENLABS_RESTRICTED_KEY` is one without the User permission. A
//! recording whose variable isn't set is left as it is.
//!
//! Every call it makes is free, unless it is told that it may spend money:
//!
//! ```text
//! FAL_KEY=... ELEVENLABS_API_KEY=... \
//!     cargo run -p studio-app --example record_exchanges -- --paid
//! ```
//!
//! That also makes the few stills, videos and maps on fal and the sound effect
//! on ElevenLabs whose exchanges are recorded, for each key that is set, and says
//! what they cost at most before it sends anything.
//!
//! The Endpoints on fal that no recording comes from run once each with:
//!
//! ```text
//! FAL_KEY=... cargo run -p studio-app --example record_exchanges -- --rest <folder>
//! ```
//!
//! That costs money too. Their exchanges are written under `<folder>`, to look
//! at and not for the tests: what was made, and what fal says it billed.
//!
//! An engine like the app's makes the checks, and the shipped adapters
//! everything else, through a recorder on this machine that passes the calls
//! on. The recorder takes out keys, account ids and signed URLs before
//! anything is written, and refuses to write what still looks like a secret.
//! Read the diff all the same before you commit it.

use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use studio_app::AppConfig;
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    BlobHash, CameraMove, CameraPath, CancelOutcome, CancelSignal, CharacterImages, ControlKind,
    ControlMap, EditRate, EndpointDescriptor, Extent, Format, Frame, FrameStreamId, JobHandle,
    JobInput, JobPhase, JobRequest, JobStatus, JobWorkspace, KeyCheck, KeyReader, KeyStatus,
    MediaReader, MediaRef, Millionths, MoveDirection, PhaseSink, PreviewSink, Provider, ProviderId,
    ProviderKey, Rational, Resolution, SecretError, Usd,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::ProvidersConfig;
use studio_ml::local::Devices;
use studio_ml::loopback::{Body, Recorder, Recording};
use studio_ml::weights::{Store, StoreConfig};

/// One recording of a check of one key. It is free.
struct Scenario {
    recording: &'static str,
    provider: &'static str,
    key: Key,
    /// Whether the check found what the recording is there to show.
    shows: fn(&KeyCheck) -> bool,
}

enum Key {
    /// The value of this environment variable.
    Variable(&'static str),
    /// Nobody's, in the form of the Provider's keys.
    MadeUp(&'static str),
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        recording: "fal/key_works",
        provider: "fal",
        key: Key::Variable("FAL_KEY"),
        shows: |found| *found == KeyCheck::Works,
    },
    Scenario {
        recording: "fal/key_rejected",
        provider: "fal",
        key: Key::MadeUp("00000000-0000-4000-8000-000000000000:00000000000000000000000000000000"),
        shows: |found| *found == KeyCheck::Rejected,
    },
    Scenario {
        recording: "elevenlabs/key_works",
        provider: "elevenlabs",
        key: Key::Variable("ELEVENLABS_API_KEY"),
        shows: |found| *found == KeyCheck::Works,
    },
    Scenario {
        recording: "elevenlabs/key_rejected",
        provider: "elevenlabs",
        key: Key::MadeUp("sk_000000000000000000000000000000000000000000000000"),
        shows: |found| *found == KeyCheck::Rejected,
    },
    Scenario {
        recording: "elevenlabs/key_restricted",
        provider: "elevenlabs",
        key: Key::Variable("ELEVENLABS_RESTRICTED_KEY"),
        // Not a refusal for another reason, such as this machine's address.
        shows: |found| matches!(found, KeyCheck::Restricted { reason } if reason.contains("permission")),
    },
];

/// One recording of something made, which costs money.
struct Made {
    recording: &'static str,
    what: What,
    /// What to make. Each still has another prompt, so that a test which
    /// replays several recordings gets the right one's answers.
    prompt: &'static str,
    cancel: Cancel,
}

/// What to make: the least of each that its Endpoint sells.
#[derive(Clone, Copy, PartialEq)]
enum What {
    /// A still of [`SIDE`] along both sides.
    Still,
    /// A second of video at 480p.
    Video,
    /// Four seconds of video at 720p that start from [`PICTURE`], which is
    /// uploaded first.
    Animation,
    /// The depth map of [`FOOTAGE`], a second of video, which is uploaded
    /// first.
    Depth,
    /// Half a second of sound.
    Sound,
    /// A still of the smallest size that Seedream makes.
    Seedream,
    /// Four seconds at 720p from text, on Veo.
    Veo,
    /// Two seconds at 480p from text, on Wan.
    Wan,
    /// Two seconds at 480p from [`PICTURE`], on Wan.
    WanAnimation,
    /// A still of the smallest size that Seedream makes, of a Character.
    Portrait,
    /// Three seconds at 720p of a Character, from [`PICTURE`], on Kling.
    Kling,
    /// Three seconds at 720p of a Character, from text, on Kling's Flash.
    KlingFlash,
    /// Two seconds at 480p of a Character, from text, on Wan.
    WanCharacter,
    /// The camera [`dollying_in`] for 3.75 seconds at 480p from [`PICTURE`],
    /// on H3 Max.
    Dolly,
    /// A still of [`SIDE`] along both sides, by the edges in [`PICTURE`]'s
    /// greys.
    Traced,
    /// 25 Frames at 480p by the greys of [`FOOTAGE`], as if they were depth,
    /// from [`PICTURE`], on LTX.
    Restyled,
}

impl What {
    fn endpoint(self) -> &'static str {
        match self {
            What::Still => "fal-ai/z-image/turbo",
            What::Video => "xai/grok-imagine-video/v1.5/lite/text-to-video",
            What::Animation => "fal-ai/veo3.1/lite/image-to-video",
            What::Depth => "fal-ai/depth-anything-video",
            What::Sound => "elevenlabs/text-to-sound-v3",
            What::Seedream => "fal-ai/bytedance/seedream/v4.5/text-to-image",
            What::Veo => "fal-ai/veo3.1/lite",
            What::Wan => "alibaba/wan-3.0/text-to-video",
            What::WanAnimation => "alibaba/wan-3.0/image-to-video",
            What::Portrait => "fal-ai/bytedance/seedream/v4.5/edit",
            What::Kling => "kling/v4/reference-to-video",
            What::KlingFlash => "kling/v4/flash/reference-to-video",
            What::WanCharacter => "alibaba/wan-3.0/reference-to-video",
            What::Dolly => "minimax/h3-max/camera-controls",
            What::Traced => "fal-ai/z-image/turbo/controlnet",
            What::Restyled => "fal-ai/ltx-2.3-22b/distilled/reference-video-to-video",
        }
    }

    /// Who makes it.
    fn maker(self) -> &'static Maker {
        match self {
            What::Sound => &MAKERS[1],
            _ => &MAKERS[0],
        }
    }

    /// How long what it makes is, in seconds.
    fn duration(self) -> Rational {
        match self {
            What::Still | What::Seedream | What::Portrait | What::Traced => Rational::ZERO,
            What::Video | What::Depth => Rational::whole(1),
            What::Wan | What::WanAnimation | What::WanCharacter => Rational::whole(2),
            What::Kling | What::KlingFlash => Rational::whole(3),
            What::Dolly => Rational::new(15, 4).expect("90 Frames"),
            What::Restyled => Rational::new(25, 24).expect("25 Frames"),
            What::Animation | What::Veo => Rational::whole(4),
            What::Sound => Rational::new(1, 2).expect("half a second"),
        }
    }

    /// The files it is made from, under this crate's folder, with those that
    /// show a Character last.
    fn sources(self) -> &'static [&'static str] {
        match self {
            What::Animation
            | What::WanAnimation
            | What::Portrait
            | What::WanCharacter
            | What::Dolly
            | What::Traced => &[PICTURE],
            What::Restyled => &[PICTURE, FOOTAGE],
            // Kling wants two views of whom it shows.
            What::KlingFlash => &[PICTURE; 2],
            What::Kling => &[PICTURE; 3],
            What::Depth => &[FOOTAGE],
            _ => &[],
        }
    }

    /// How many of its files show a Character.
    fn views(self) -> usize {
        match self {
            What::Portrait | What::WanCharacter => 1,
            What::Kling | What::KlingFlash => 2,
            _ => 0,
        }
    }

    /// The size of its Frames, and its Resolution if one is asked for.
    fn size(self) -> (Format, Option<Resolution>) {
        let (width, height, resolution) = match self {
            What::Still | What::Traced => (SIDE, SIDE, None),
            What::Seedream | What::Portrait => (1920, 1920, Resolution::new(1920)),
            What::Animation | What::Veo | What::Kling | What::KlingFlash => {
                (1280, 720, Resolution::new(720))
            }
            What::Video | What::Wan | What::WanAnimation | What::WanCharacter | What::Dolly => {
                (853, 480, Resolution::new(480))
            }
            What::Restyled => (864, 480, Resolution::new(480)),
            What::Depth | What::Sound => (1, 1, None),
        };
        (Format::new(width, height).expect("a size"), resolution)
    }

    fn request(self, prompt: &str, inputs: &[JobInput]) -> JobRequest {
        let rate = EditRate::new(24, 1).expect("a rate");
        let (prompt, seed) = (prompt.to_owned(), 0);
        let duration = self.duration();
        let (frame_size, resolution) = self.size();
        let views = &inputs[inputs.len() - self.views()..];
        let shown = CharacterImages {
            name: "Skerry".to_owned(),
            images: views.iter().map(|view| view.media.clone()).collect(),
        };
        let characters = match views {
            [] => Vec::new(),
            _ => vec![shown],
        };
        let steered = |kind| {
            let map = inputs.last().map(|map| ControlMap {
                kind,
                media: map.media.clone(),
                strength: Some(Millionths::ONE),
            });
            map.into_iter().collect()
        };
        match self {
            What::Traced => JobRequest::TextToImage {
                controls: steered(ControlKind::Edges),
                characters,
                prompt,
                frame_size,
                resolution,
                seed,
            },
            What::Restyled => JobRequest::ImageToVideo {
                audio: None,
                controls: steered(ControlKind::Depth),
                characters,
                first_image: inputs[0].media.clone(),
                prompt,
                duration,
                frame_size,
                resolution,
                rate,
                camera: None,
                seed,
            },
            What::Still | What::Seedream | What::Portrait => JobRequest::TextToImage {
                controls: Vec::new(),
                characters,
                prompt,
                frame_size,
                resolution,
                seed,
            },
            What::Video | What::Veo | What::Wan | What::KlingFlash | What::WanCharacter => {
                JobRequest::TextToVideo {
                    audio: None,
                    controls: Vec::new(),
                    characters,
                    prompt,
                    duration,
                    frame_size,
                    resolution,
                    rate,
                    camera: None,
                    seed,
                }
            }
            What::Animation | What::WanAnimation | What::Kling | What::Dolly => {
                JobRequest::ImageToVideo {
                    audio: None,
                    controls: Vec::new(),
                    characters,
                    first_image: inputs[0].media.clone(),
                    prompt,
                    duration,
                    frame_size,
                    resolution,
                    rate,
                    camera: (self == What::Dolly).then(dollying_in),
                    seed,
                }
            }
            What::Depth => JobRequest::DepthEstimation {
                media: inputs[0].media.clone(),
            },
            What::Sound => JobRequest::TextToSoundEffect {
                prompt,
                duration: Some(duration),
                seed,
            },
        }
    }

    /// The most that can be billed for one: fal may bill a started megapixel
    /// as a whole one, and ElevenLabs a started second.
    fn cost(self) -> Usd {
        let key = ProviderKey::parse("none").expect("a key");
        let (_, endpoint) = serving(self, key, &ProvidersConfig::default());
        let price = endpoint.price.expect("a price");
        let (duration, (size, _)) = (self.duration(), self.size());
        let made = Extent {
            text_length: None,
            // Only this one is billed by it, and not as a started one.
            frame_size: (self == What::Restyled).then_some(size),
            duration: Some(duration),
            frames: (self == What::Restyled).then_some(25),
        };
        match self {
            What::Still | What::Seedream | What::Portrait | What::Traced | What::Sound => {
                price.amount
            }
            _ => price.estimate(&made, self.size().1).usd,
        }
    }
}

/// A Provider that makes what costs money.
struct Maker {
    provider: &'static str,
    name: &'static str,
    /// The environment variable with its key.
    variable: &'static str,
}

const MAKERS: &[Maker] = &[
    Maker {
        provider: studio_ml::FAL,
        name: "fal",
        variable: "FAL_KEY",
    },
    Maker {
        provider: studio_ml::ELEVENLABS,
        name: "ElevenLabs",
        variable: "ELEVENLABS_API_KEY",
    },
];

/// When to cancel a Job.
#[derive(Clone, Copy, PartialEq)]
enum Cancel {
    /// Once it is made, which changes nothing.
    Late,
    /// As soon as it is submitted. The recording is of one that never ran.
    AtOnce,
    /// Once it runs. The recording is of one that stopped then, and shows
    /// what fal says it billed for it.
    Running,
}

/// The picture to animate, under this crate's folder. It was drawn for this.
const PICTURE: &str = "tests/fixtures/lighthouse.png";
/// The video to map, under this crate's folder: greys that a script made.
const FOOTAGE: &str = "../studio-media/tests/fixtures/counter-vp9.webm";
/// Half a second of a plain tone as an MP3, in Base64.
const TONE: &str = include_str!("../tests/fixtures/tone.mp3.base64");
/// The size of the stills, along both sides: small, as the recording has the
/// file in it.
const SIDE: u32 = 256;

const MADE: &[Made] = &[
    Made {
        what: What::Still,
        recording: "fal/still_made",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Still,
        recording: "fal/still_cancelled",
        prompt: "A lighthouse nobody waits for",
        cancel: Cancel::AtOnce,
    },
    Made {
        what: What::Still,
        recording: "fal/still_cancelled_running",
        prompt: "A lighthouse somebody gives up",
        cancel: Cancel::Running,
    },
    Made {
        what: What::Video,
        recording: "fal/video_made",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Animation,
        recording: "fal/picture_animated",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Depth,
        recording: "fal/video_mapped",
        prompt: "",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Sound,
        recording: "elevenlabs/sound_made",
        prompt: "A foghorn over calm water",
        cancel: Cancel::Late,
    },
];

/// The Endpoints that nothing in [`MADE`] is made on, once each, for as little
/// as they take. They are run to see that they work and what they cost.
const REST: &[Made] = &[
    Made {
        what: What::Seedream,
        recording: "seedream",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Veo,
        recording: "veo_from_text",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Wan,
        recording: "wan_from_text",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::WanAnimation,
        recording: "wan_from_picture",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Portrait,
        recording: "seedream_of_a_character",
        prompt: "Skerry in a storm",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Kling,
        recording: "kling_of_a_character",
        prompt: "Skerry at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::KlingFlash,
        recording: "kling_flash_of_a_character",
        prompt: "Skerry at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::WanCharacter,
        recording: "wan_of_a_character",
        prompt: "Skerry at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Dolly,
        recording: "h3_by_a_camera",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Traced,
        recording: "z_image_by_edges",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
    Made {
        what: What::Restyled,
        recording: "ltx_by_depth",
        prompt: "A lighthouse at dusk",
        cancel: Cancel::Late,
    },
];

/// How long to wait between two polls of a Job.
const PACE: Duration = Duration::from_millis(200);
/// How long a Job may take.
const PATIENCE: Duration = Duration::from_secs(900);

fn main() -> ExitCode {
    let folder = Recording::folder();
    let mut failed = false;
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let paid = match arguments.as_slice() {
        [] => false,
        ["--paid"] => true,
        ["--rest", folder] => return run_the_rest(Path::new(folder)),
        _ => {
            eprintln!("usage: record_exchanges [--paid | --rest <folder>]");
            return ExitCode::FAILURE;
        }
    };
    let mut paid_keys = Vec::new();
    for maker in MAKERS {
        match std::env::var(maker.variable).ok().filter(|_| paid) {
            Some(key) => {
                println!("{}", what_it_costs(MADE, maker));
                paid_keys.push((maker.provider, key));
            }
            None => println!(
                "what is made on {}: left as it is; it needs {} and --paid",
                maker.name, maker.variable
            ),
        }
    }
    for scenario in SCENARIOS {
        let name = scenario.recording;
        let key = match scenario.key {
            Key::MadeUp(key) => key.to_owned(),
            Key::Variable(variable) => match std::env::var(variable) {
                Ok(key) => key,
                Err(_) => {
                    println!("{name}: left as it is, as {variable} isn't set");
                    continue;
                }
            },
        };
        match record(scenario, &key, &ProvidersConfig::default(), &folder) {
            Ok(()) => println!("{name}: recorded"),
            Err(error) => {
                eprintln!("{name}: left as it is: {error}");
                failed = true;
            }
        }
    }
    for made in MADE {
        let name = made.recording;
        let maker = made.what.maker().provider;
        let Some((_, key)) = paid_keys.iter().find(|(provider, _)| *provider == maker) else {
            continue;
        };
        match record_made(made, key, &ProvidersConfig::default(), &folder, PACE) {
            Ok(()) => println!("{name}: recorded"),
            Err(error) => {
                eprintln!("{name}: left as it is: {error}");
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Makes what is in [`REST`] and writes the exchanges under `folder`.
fn run_the_rest(folder: &Path) -> ExitCode {
    let maker = &MAKERS[0];
    let Ok(key) = std::env::var(maker.variable) else {
        eprintln!("it needs {}", maker.variable);
        return ExitCode::FAILURE;
    };
    println!("{}", what_it_costs(REST, maker));
    let mut code = ExitCode::SUCCESS;
    for made in REST {
        let (name, started) = (made.what.endpoint(), Instant::now());
        match record_made(made, &key, &ProvidersConfig::default(), folder, PACE) {
            Ok(()) => println!("{name}: made in {} s", started.elapsed().as_secs()),
            Err(error) => {
                eprintln!("{name}: {error}");
                code = ExitCode::FAILURE;
            }
        }
    }
    code
}

/// Plays `scenario` with `key` and writes its recording under `folder`. The
/// requests go on to the Providers as `hosts` says.
fn record(
    scenario: &Scenario,
    key: &str,
    hosts: &ProvidersConfig,
    folder: &Path,
) -> Result<(), String> {
    let key = ProviderKey::parse(key).map_err(|error| error.to_string())?;
    let recorder = Recorder::start(hosts).map_err(|error| error.to_string())?;
    let cache = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut config = AppConfig::new(cache.path().to_owned());
    config.providers.loopback_port = Some(recorder.port());
    let engine = studio_app::compose(&config).map_err(|error| error.to_string())?;
    let provider = ProviderId(scenario.provider.to_owned());
    let checked = engine
        .request(Request::new(Command::SetProviderKey {
            provider: provider.clone(),
            key: key.clone(),
        }))
        .and_then(|_| engine.request(Request::new(Command::CheckProviderKey { provider })));
    engine.shutdown();

    let recording = recorder.take(&[key]).map_err(|error| error.to_string())?;
    let found = match checked.map_err(|error| error.to_string())? {
        Reply::ProviderUpdated { status } => match status.key {
            KeyStatus::Set {
                last_check: Some(found),
                ..
            } => found,
            other => return Err(format!("the key wasn't checked: {other:?}")),
        },
        other => return Err(format!("the key wasn't checked: {other:?}")),
    };
    if !(scenario.shows)(&found) {
        return Err(format!("the check found something else: {found:?}"));
    }
    if recording.exchanges.len() != 1 {
        return Err("it took more than one request; try again later".to_owned());
    }
    recording
        .save(folder, scenario.recording)
        .map_err(|error| error.to_string())
}

/// The user, for one adapter alone, with nothing but this key of that
/// Provider's.
struct OneKey(&'static str, ProviderKey);

impl KeyReader for OneKey {
    fn read(&self, provider: &ProviderId) -> Result<Option<ProviderKey>, SecretError> {
        Ok((provider.0 == self.0).then(|| self.1.clone()))
    }
}

/// Remembers the phase a Job is in, and shows no Previews.
#[derive(Default)]
struct Sinks(Mutex<Option<JobPhase>>);

impl PhaseSink for Sinks {
    fn enter(&self, phase: JobPhase) {
        *self.0.lock().unwrap() = Some(phase);
    }
}

impl PreviewSink for Sinks {
    fn open_stream(&self) -> FrameStreamId {
        FrameStreamId(1)
    }

    fn push(&self, _: FrameStreamId, _: &Frame) {}
}

/// The adapter that makes `what` and its Endpoint for that, with `key`. The
/// requests go on to `hosts`.
fn serving(
    what: What,
    key: ProviderKey,
    hosts: &ProvidersConfig,
) -> (Arc<dyn Provider>, EndpointDescriptor) {
    let serves = |provider: Arc<dyn Provider>| {
        let mut endpoints = provider.endpoints().into_iter();
        let endpoint = endpoints.find(|endpoint| endpoint.id.0 == what.endpoint())?;
        Some((provider, endpoint))
    };
    // It asks for no Model of this machine, so nothing makes the folder.
    let nowhere = StoreConfig {
        dir: "no-models".into(),
        licences_file: "no-licences.json".into(),
        jobs_download: false,
    };
    let weights = Arc::new(Store::new(nowhere, Vec::new(), hosts));
    let keys = Arc::new(OneKey(what.maker().provider, key));
    let devices = Devices::cpu_only();
    let mut providers = studio_ml::providers(hosts, keys, weights, devices).into_iter();
    providers.find_map(serves).expect("an Endpoint")
}

/// What `made` costs at most on `maker`: fal may bill what was cancelled as
/// any other.
fn what_it_costs(made: &[Made], maker: &Maker) -> String {
    let mut lines = String::new();
    let mut all = 0;
    for (what, name) in [
        (What::Still, "stills of 256 by 256"),
        (What::Video, "video of 1 second at 480p"),
        (What::Animation, "video of 4 seconds at 720p from a picture"),
        (What::Depth, "depth map of 1 second of video"),
        (What::Sound, "sound of half a second"),
        (What::Seedream, "still of 1920 by 1920"),
        (What::Veo, "video of 4 seconds at 720p"),
        (What::Wan, "video of 2 seconds at 480p"),
        (
            What::WanAnimation,
            "video of 2 seconds at 480p from a picture",
        ),
        (What::Portrait, "still of 1920 by 1920 of a Character"),
        (
            What::Kling,
            "video of 3 seconds at 720p of a Character, from a picture",
        ),
        (
            What::KlingFlash,
            "video of 3 seconds at 720p of a Character",
        ),
        (
            What::WanCharacter,
            "video of 2 seconds at 480p of a Character",
        ),
        (
            What::Dolly,
            "video of 3.75 seconds at 480p by a camera, from a picture",
        ),
        (What::Traced, "still of 256 by 256 by a Control Map"),
        (
            What::Restyled,
            "video of 25 Frames at 480p by a Control Map, from a picture",
        ),
    ] {
        let count = made.iter().filter(|made| made.what == what).count() as u64;
        if count == 0 || what.maker().provider != maker.provider {
            continue;
        }
        let (each, endpoint) = (what.cost(), what.endpoint());
        all += each.as_nanos() * count;
        lines += &format!("making {count} {name} with {endpoint}, for ${each} each at most\n");
    }
    let all = Usd::from_nanos(all);
    format!("{lines}that is ${all} in all on {}", maker.name)
}

/// Makes `wanted` with `key`, polling it every `pace`, and writes its
/// recording under `folder`. The requests go on to its maker as `hosts` says.
fn record_made(
    wanted: &Made,
    key: &str,
    hosts: &ProvidersConfig,
    folder: &Path,
    pace: Duration,
) -> Result<(), String> {
    let key = ProviderKey::parse(key).map_err(|error| error.to_string())?;
    let recorder = Recorder::start(hosts).map_err(|error| error.to_string())?;
    let through_it = ProvidersConfig {
        loopback_port: Some(recorder.port()),
        ..ProvidersConfig::default()
    };
    let (provider, endpoint) = serving(wanted.what, key.clone(), &through_it);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let made = runtime.block_on(async {
        let making = make(wanted, &*provider, &endpoint, pace);
        let gave_up = |_| Err(format!("{} took too long", wanted.what.maker().name));
        tokio::time::timeout(PATIENCE, making)
            .await
            .unwrap_or_else(gave_up)
    });

    let recording = recorder.take(&[key]);
    made?;
    let mut recording = recording.map_err(|error| error.to_string())?;
    // The same news twice is of no use to a test.
    recording.exchanges.dedup();
    match wanted.what {
        What::Sound => leave_out_the_sound(&mut recording),
        What::Depth | What::Restyled => leave_out_the_copy(&mut recording),
        _ => {}
    }
    recording
        .save(folder, wanted.recording)
        .map_err(|error| error.to_string())
}

/// Puts [`TONE`] in place of the sound in `recording`. ElevenLabs' terms don't
/// let anyone share a sound by itself, and the recordings are public.
/// <https://elevenlabs.io/sound-effects-terms>
fn leave_out_the_sound(recording: &mut Recording) {
    for exchange in &mut recording.exchanges {
        if let Some(sound @ Body::Bytes(_)) = &mut exchange.response.body {
            *sound = Body::Bytes(TONE.trim_end().to_owned());
        }
    }
}

/// Says what the upload in `recording` is instead of what its bytes are, which
/// another machine's encoder may make differently.
fn leave_out_the_copy(recording: &mut Recording) {
    for exchange in &mut recording.exchanges {
        if let Some(copy @ Body::Bytes(_)) = &mut exchange.request.body {
            *copy = Body::Encoded("the video, as VP9 in WebM".to_owned());
        }
    }
}

/// A camera that goes a metre ahead in three seconds, a quarter of the way to
/// what it looks at.
fn dollying_in() -> CameraPath {
    let ahead = CameraMove {
        direction: MoveDirection::DollyIn,
        amount: Millionths::ONE,
        start: Rational::ZERO,
        end: Rational::whole(3),
    };
    let camera = CameraPath::default().with_moves(&[ahead]);
    camera.expect("a camera that goes ahead")
}

/// `file`, one of this crate's, as a Job is given it.
fn input(file: &str) -> Result<JobInput, String> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    let bytes = std::fs::read(&file).map_err(|error| error.to_string())?;
    let spec = Reader::new(Decoding::Software).probe(&file);
    let media = MediaRef {
        blob: BlobHash::of(&bytes),
        spec: spec.map_err(|error| error.to_string())?,
    };
    Ok(JobInput { media, file })
}

/// Submits `wanted`, cancels it when it says and polls it to its end, which
/// must be the one its recording is there to show.
async fn make(
    wanted: &Made,
    provider: &dyn Provider,
    endpoint: &EndpointDescriptor,
    pace: Duration,
) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let sinks = Arc::new(Sinks::default());
    let inputs = wanted.what.sources().iter().map(|file| input(file));
    let inputs: Vec<_> = inputs.collect::<Result<_, _>>()?;
    let request = wanted.what.request(wanted.prompt, &inputs);
    let workspace = JobWorkspace {
        dir: dir.path().to_owned(),
        inputs,
        media_reader: Arc::new(Reader::new(Decoding::Software)),
        media_writer: Arc::new(Writer::new()),
        previews: sinks.clone(),
        phases: sinks.clone(),
        cancel: CancelSignal::default(),
    };
    let job = provider
        .submit(endpoint, &request, &workspace)
        .await
        .map_err(|error| error.to_string())?;
    let cancel = async |job: &JobHandle| {
        let cancelled = provider.cancel(job).await;
        cancelled.map_err(|error| error.to_string())
    };
    let mut cancelled = None;
    if wanted.cancel == Cancel::AtOnce {
        cancelled = Some(cancel(&job).await?);
    }
    let ended = loop {
        let status = provider.poll(&job, &workspace).await;
        let status = status.map_err(|error| error.to_string())?;
        if status.is_terminal() {
            break status;
        }
        let running = *sinks.0.lock().unwrap() == Some(JobPhase::Running);
        if wanted.cancel == Cancel::Running && running && cancelled.is_none() {
            cancelled = Some(cancel(&job).await?);
        } else {
            tokio::time::sleep(pace).await;
        }
    };
    if wanted.cancel == Cancel::Late {
        cancelled = Some(cancel(&job).await?);
    }
    let as_wanted = match wanted.cancel {
        Cancel::Late => matches!(ended, JobStatus::Succeeded { .. }),
        Cancel::AtOnce => {
            cancelled == Some(CancelOutcome::Honoured) && ended == JobStatus::Cancelled
        }
        Cancel::Running => {
            cancelled == Some(CancelOutcome::NotHonoured) && ended == JobStatus::Cancelled
        }
    };
    match as_wanted {
        true => Ok(()),
        false => Err(format!(
            "it went otherwise, and may have been billed: the cancel was {cancelled:?} and the \
             Job ended {ended:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{Value, json};
    use studio_ml::loopback::{Fault, Loopback, Source, scan_recordings};

    use super::*;

    const KEY: &str = "3f2b8c1d-9e4a-4b7c-8d6e-5f0a1b2c3d4e:0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    fn passing_on_to(vendor: &Loopback) -> ProvidersConfig {
        ProvidersConfig {
            loopback_port: Some(vendor.port()),
            ..ProvidersConfig::default()
        }
    }

    #[test]
    fn every_scenario_writes_a_recording_that_replays_and_holds_no_secret() {
        let folder = tempfile::tempdir().unwrap();
        for scenario in SCENARIOS {
            let expected = Recording::load(scenario.recording);
            let vendor = Loopback::replay([expected.clone()]);

            record(scenario, KEY, &passing_on_to(&vendor), folder.path()).unwrap();

            let file = folder.path().join(format!("{}.json", scenario.recording));
            let written: Recording = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            assert_eq!(written.source, Source::Recorded);
            assert_eq!(written.exchanges, expected.exchanges);
        }
        let found = scan_recordings(folder.path());
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn everything_made_writes_a_recording_that_replays_and_holds_no_secret() {
        let folder = tempfile::tempdir().unwrap();
        for made in MADE {
            let expected = Recording::load(made.recording);
            let vendor = Loopback::replay([expected.clone()]);
            let hosts = passing_on_to(&vendor);

            record_made(made, KEY, &hosts, folder.path(), Duration::ZERO).unwrap();

            let file = folder.path().join(format!("{}.json", made.recording));
            let written: Recording = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            assert_eq!(written.source, Source::Recorded);
            assert_eq!(written.exchanges, expected.exchanges);
        }
        let found = scan_recordings(folder.path());
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn a_sound_of_elevenlabs_is_not_written_down() {
        let folder = tempfile::tempdir().unwrap();
        let sound = MADE.iter().find(|made| made.what == What::Sound).unwrap();
        let mut theirs = Recording::load(sound.recording);
        theirs.exchanges[0].response.body = Some(Body::Bytes("/+NoZWFy".to_owned()));
        let vendor = Loopback::replay([theirs]);

        record_made(
            sound,
            KEY,
            &passing_on_to(&vendor),
            folder.path(),
            Duration::ZERO,
        )
        .unwrap();

        let file = folder.path().join(format!("{}.json", sound.recording));
        let written: Recording = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let tone = Recording::load(sound.recording);
        assert_eq!(written.exchanges, tone.exchanges);
    }

    /// One that was too late to cancel is no recording of a cancelled one.
    #[test]
    fn a_still_that_goes_otherwise_leaves_its_recording_alone() {
        let folder = tempfile::tempdir().unwrap();
        let mut finished = Recording::load("fal/still_made");
        let Some(Body::Json(input)) = &mut finished.exchanges[0].request.body else {
            panic!("the submission comes first");
        };
        input["prompt"] = MADE[1].prompt.into();
        let vendor = Loopback::replay([finished]);

        let refused = record_made(
            &MADE[1],
            KEY,
            &passing_on_to(&vendor),
            folder.path(),
            Duration::ZERO,
        );

        assert!(refused.unwrap_err().contains("may have been billed"));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_it_costs_is_said_for_the_worst_case() {
        assert_eq!(
            what_it_costs(MADE, &MAKERS[0]),
            "making 3 stills of 256 by 256 with fal-ai/z-image/turbo, for $0.005 each at most\n\
             making 1 video of 1 second at 480p with \
             xai/grok-imagine-video/v1.5/lite/text-to-video, for $0.02 each at most\n\
             making 1 video of 4 seconds at 720p from a picture with \
             fal-ai/veo3.1/lite/image-to-video, for $0.12 each at most\n\
             making 1 depth map of 1 second of video with fal-ai/depth-anything-video, for $0.04 \
             each at most\n\
             that is $0.195 in all on fal"
        );
        assert_eq!(
            what_it_costs(MADE, &MAKERS[1]),
            "making 1 sound of half a second with elevenlabs/text-to-sound-v3, for $0.008 each at \
             most\n\
             that is $0.008 in all on ElevenLabs"
        );
        assert_eq!(
            what_it_costs(REST, &MAKERS[0]),
            "making 1 still of 1920 by 1920 with fal-ai/bytedance/seedream/v4.5/text-to-image, \
             for $0.04 each at most\n\
             making 1 video of 4 seconds at 720p with fal-ai/veo3.1/lite, for $0.12 each at \
             most\n\
             making 1 video of 2 seconds at 480p with alibaba/wan-3.0/text-to-video, for $0.10 \
             each at most\n\
             making 1 video of 2 seconds at 480p from a picture with \
             alibaba/wan-3.0/image-to-video, for $0.10 each at most\n\
             making 1 still of 1920 by 1920 of a Character with \
             fal-ai/bytedance/seedream/v4.5/edit, for $0.04 each at most\n\
             making 1 video of 3 seconds at 720p of a Character, from a picture with \
             kling/v4/reference-to-video, for $0.471 each at most\n\
             making 1 video of 3 seconds at 720p of a Character with \
             kling/v4/flash/reference-to-video, for $0.282 each at most\n\
             making 1 video of 2 seconds at 480p of a Character with \
             alibaba/wan-3.0/reference-to-video, for $0.10 each at most\n\
             making 1 video of 3.75 seconds at 480p by a camera, from a picture with \
             minimax/h3-max/camera-controls, for $0.1875 each at most\n\
             making 1 still of 256 by 256 by a Control Map with fal-ai/z-image/turbo/controlnet, \
             for $0.0065 each at most\n\
             making 1 video of 25 Frames at 480p by a Control Map, from a picture with \
             fal-ai/ltx-2.3-22b/distilled/reference-video-to-video, for $0.01249344 each at \
             most\n\
             that is $1.45949344 in all on fal"
        );
    }

    /// Those of M5 and M6, which are run once each when their live checks are, by
    /// hand (<https://github.com/dhyoprd/creative-studio/issues/284> and
    /// <https://github.com/dhyoprd/creative-studio/issues/348>).
    const CHECKED_LIVE_LATER: &[&str] = &[
        "elevenlabs/eleven-v4",
        "elevenlabs/eleven-v4-turbo",
        "elevenlabs/forced-alignment",
        "elevenlabs/instant-voice-clone",
        "elevenlabs/music-v2.5",
        "bytedance/omnihuman/v2",
        "fal-ai/bytedance/omnihuman/v1.5",
        "fal-ai/ltx-2.3-22b/distilled/audio-to-video",
        "fal-ai/sync-lipsync/v2",
        "fal-ai/sync-lipsync/v3",
        "fal-ai/chatterbox/text-to-speech",
        "fal-ai/chatterbox/text-to-speech/turbo",
        "fal-ai/stable-audio-25/text-to-audio",
        "mirelo-ai/sfx2.1/video-to-audio",
        "bytedance/seed3d/v3",
        "fal-ai/hyper3d/rodin/v2.5",
        "fal-ai/trellis-2",
        "speridlabs/idol",
        "tripo3d/h3.5/image-to-3d",
    ];

    #[test]
    fn every_cloud_endpoint_is_run_by_one_of_the_two_flags_or_in_later_live_checks() {
        let run = MADE.iter().chain(REST).map(|made| made.what.endpoint());
        let run: BTreeSet<_> = run
            .chain(CHECKED_LIVE_LATER.iter().copied())
            .map(str::to_owned)
            .collect();
        let key = ProviderKey::parse(KEY).unwrap();
        let mut offered = BTreeSet::new();
        for what in [What::Still, What::Sound] {
            let (provider, _) = serving(what, key.clone(), &ProvidersConfig::default());
            offered.extend(
                provider
                    .endpoints()
                    .into_iter()
                    .map(|endpoint| endpoint.id.0),
            );
        }
        assert_eq!(run, offered);
    }

    /// No recording of these is kept, so the answers are those of others in
    /// their place.
    #[test]
    fn the_rest_are_asked_for_at_their_cheapest_and_what_comes_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        for (made, (like, theirs, input)) in REST.iter().zip([
            (
                "fal/still_made",
                What::Still,
                json!({
                    "prompt": "A lighthouse at dusk",
                    "image_size": { "width": 1920, "height": 1920 },
                    "seed": 0,
                    "num_images": 1,
                    "max_images": 1,
                }),
            ),
            (
                "fal/video_made",
                What::Video,
                json!({
                    "prompt": "A lighthouse at dusk",
                    "aspect_ratio": "16:9",
                    "duration": "4s",
                    "resolution": "720p",
                    "generate_audio": false,
                    "auto_fix": false,
                    "seed": 0,
                }),
            ),
            ("fal/video_made", What::Video, wan(None)),
            ("fal/picture_animated", What::Animation, wan(Some(UPLOADED))),
            (
                "fal/still_made",
                What::Still,
                json!({
                    "prompt": "Figure 1 shows Skerry.\nSkerry in a storm",
                    "image_size": { "width": 1920, "height": 1920 },
                    "seed": 0,
                    "num_images": 1,
                    "max_images": 1,
                    "image_urls": [UPLOADED],
                }),
            ),
            ("fal/picture_animated", What::Animation, {
                let mut input = kling();
                input["start_image_url"] = UPLOADED.into();
                input
            }),
            ("fal/picture_animated", What::Animation, kling()),
            ("fal/picture_animated", What::Animation, {
                let mut input = wan(None);
                input["prompt"] = "Image 1 shows Skerry.\nSkerry at dusk".into();
                input["reference_image_urls"] = json!([UPLOADED]);
                input
            }),
            // `tests/fal_camera.rs` has the poses.
            ("fal/picture_animated", What::Animation, Value::Null),
            (
                "fal/still_made",
                What::Still,
                json!({
                    "prompt": "A lighthouse at dusk",
                    "image_size": { "width": 256, "height": 256 },
                    "seed": 0,
                    "num_images": 1,
                    "output_format": "png",
                    "enable_prompt_expansion": false,
                    "control_scale": 1.0,
                    "preprocess": "none",
                    "image_url": UPLOADED,
                }),
            ),
            (
                "fal/video_mapped",
                What::Depth,
                json!({
                    "prompt": "A lighthouse at dusk",
                    "video_size": { "width": 864, "height": 480 },
                    "match_video_length": false,
                    "num_frames": 25,
                    "match_input_fps": false,
                    "fps": 24.0,
                    "generate_audio": false,
                    "camera_lora": "none",
                    "enable_prompt_expansion": false,
                    "video_strength": 1.0,
                    "preprocessor": "none",
                    "ic_lora_type": "union",
                    "seed": 0,
                    "image_url": UPLOADED,
                    "video_url": UPLOADED.replace("png", "webm"),
                }),
            ),
        ]) {
            // Any of them may upload the picture first, and look whether it
            // is still there before giving it again.
            let mut upload = Recording::load("fal/picture_animated");
            upload.exchanges.truncate(2);
            let mut there = upload.exchanges[1].clone();
            there.request.method = "GET".to_owned();
            there.request.url = UPLOADED.to_owned();
            there.request.headers.clear();
            there.response.body = there.request.body.take();
            upload.exchanges.push(there);
            let answers = in_place_of(like, theirs, made.what, &input);
            let vendor = Loopback::replay([answers, upload]);

            record_made(
                made,
                KEY,
                &passing_on_to(&vendor),
                folder.path(),
                Duration::ZERO,
            )
            .unwrap();

            assert!(
                folder
                    .path()
                    .join(format!("{}.json", made.recording))
                    .exists()
            );
        }
    }

    /// The recording `name`, of `theirs`, as if `ours` had been asked for
    /// with `input`, or with anything if that is null.
    fn in_place_of(name: &str, theirs: What, ours: What, input: &Value) -> Recording {
        // fal names a request by the first two parts of its Endpoint.
        let requests = |what: What| {
            let mut parts = what.endpoint().split('/');
            let (owner, app) = (parts.next().unwrap(), parts.next().unwrap());
            format!("{owner}/{app}/requests")
        };
        let recording = serde_json::to_string(&Recording::load(name)).unwrap();
        let recording = recording
            // First, as the whole of an Endpoint may be the start of this.
            .replace(&requests(theirs), &requests(ours))
            .replace(theirs.endpoint(), ours.endpoint());
        let mut recording: Recording = serde_json::from_str(&recording).unwrap();
        let submission = recording
            .exchanges
            .iter_mut()
            .find(|exchange| exchange.request.url.ends_with(ours.endpoint()));
        submission.unwrap().request.body = Some(match input {
            Value::Null => Body::Encoded("whatever it is".to_owned()),
            input => Body::Json(input.clone()),
        });
        recording
    }

    /// Where fal keeps the picture in `fal/picture_animated`.
    const UPLOADED: &str = "https://v3b.fal.media/files/b/scrubbed0001/scrubbed0002.png";

    fn kling() -> Value {
        json!({
            "prompt": "@Element1 shows Skerry.\nSkerry at dusk",
            "aspect_ratio": "16:9",
            "duration": 3,
            "resolution": "720p",
            "elements": [{
                "frontal_image_url": UPLOADED,
                "reference_image_urls": [UPLOADED],
            }],
        })
    }

    fn wan(picture: Option<&str>) -> Value {
        let mut input = json!({
            "prompt": "A lighthouse at dusk",
            "aspect_ratio": "16:9",
            "duration": 2,
            "resolution": "480p",
            "audio": false,
            "seed": 0,
        });
        if let Some(picture) = picture {
            input["start_image_url"] = picture.into();
        }
        input
    }

    #[test]
    fn a_scenario_that_goes_otherwise_leaves_its_recording_alone() {
        let folder = tempfile::tempdir().unwrap();
        for fault in [Fault::status(401, []), Fault::status(503, [])] {
            let vendor = Loopback::replay([Recording::load("fal/key_works")]);
            vendor.script("", [fault]);

            let refused = record(&SCENARIOS[0], KEY, &passing_on_to(&vendor), folder.path());

            assert!(refused.is_err());
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }
}
