//! Ticket #280: lips moved to a line, a still that talks and video driven by
//! sound on fal. A user with a fal key and nothing else makes a Dialogue, in
//! process and over JSON-RPC against `studio-app --headless`. The answers are
//! written from fal's documentation. `provider_contract.rs` has what every
//! Endpoint must do.

mod common;

use common::loopback::{in_process, over_json_rpc, sent};
use std::path::{Path, PathBuf};

use common::fal::{
    ANIMATION_ENDPOINT, CHEAPER_LIP_SYNC_ENDPOINT, DRIVEN_ENDPOINT, ENDPOINT, LIP_SYNC_ENDPOINT,
    PROMPT, SHORT_TALKING_ENDPOINT, SIDE, SPEECH_ENDPOINT, TALKING_ENDPOINT, copies, fal, file_at,
    grey, picture, still_and_animation, upload_of_a_sound, upload_of_a_video, uploaded_to, uploads,
    write_greys,
};
use common::film::Film;
use common::jobs::{Workspace, decode, media};
use common::secrecy::{KEY, set};
use common::sounds::{RATE, compiled, read, refusals, source, why_not, write};
use common::spoken::{agreeing_to, cast, needs, refer, video_spec};
use common::studio::Studio;
use serde_json::{Value, json};
use studio_core::api::{Request, RunOutcome};
use studio_core::{
    ColorMeta, ColorRange, CompileError, Format, Frame, JobRequest, LimitUnmet, MediaSpec,
    MediaWriter, NodeId, ParamValue, PixelFormat, Place, Rational, RejectionReason, Resolution,
    ResolutionChoice, SoundLayout, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::FAL;
use studio_ml::loopback::{Body, Fault, Loopback, Recording};

const LINES: [&str; 2] = ["Who lit the lamp?", "Nobody has for years."];

/// A film of a user who has a fal key and nothing else.
fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    studio.request(Request::new(set(FAL, KEY))).unwrap();
    Film::new(studio, bundles, 30, (SIDE, SIDE))
}

/// The server as it is for a still, the video that starts on it, [`LINES`] by
/// somebody in a recording, and the lips of the video moved to one of them.
/// What comes back has the picture of that video.
fn server() -> Loopback {
    let film = still_and_animation();
    let (video, video_at) = upload_of_a_video();
    let (sound, sound_at) = upload_of_a_sound();
    let mut recording = numbered("fal/speech_made", 5);
    recording.exchanges.truncate(2);
    let voice_at = uploaded_to(&recording);
    recording.exchanges.push(file_at(&voice_at, b"a sound"));
    // Two lines that start together may each upload the recording. The second
    // of them then has the link that the line for the lips gets too.
    let links = [voice_at, sound_at.clone()];
    let asked = LINES.iter().flat_map(|text| {
        let asked = move |link| json!({ "text": text, "seed": u32::MAX, "audio_url": link });
        links.iter().map(asked)
    });
    let heard = (5..).zip(asked).map(|(number, asked)| {
        let mut line = numbered("fal/speech_made", number);
        line.exchanges.drain(..2);
        submit(&mut line, asked);
        line
    });
    let mut lips = numbered("fal/picture_animated", 9);
    lips.exchanges.drain(..2);
    let json = serde_json::to_string(&lips).unwrap();
    let json = json.replace("fal-ai/veo3.1/lite/image-to-video", LIP_SYNC_ENDPOINT);
    let json = json.replace("fal-ai/veo3.1/", "fal-ai/sync-lipsync/");
    let mut lips: Recording = serde_json::from_str(&json).unwrap();
    let asked = json!({
        "video_url": video_at,
        "audio_url": sound_at,
        "sync_mode": "silence",
    });
    submit(&mut lips, asked);
    // What is uploaded first is the recording of whoever speaks.
    Loopback::replay(
        film.into_iter()
            .chain([recording, video, sound, lips])
            .chain(heard)
            .collect::<Vec<_>>(),
    )
}

/// A recording whose ids and links are no other one's.
fn numbered(name: &str, number: u8) -> Recording {
    let json = serde_json::to_string(&Recording::load(name)).unwrap();
    let json = json.replace("-4000-8000-0000", &format!("-4000-8000-000{number}"));
    serde_json::from_str(&json.replace("scrubbed", &format!("scrubbed{number}"))).unwrap()
}

/// Has the submission in `recording` be one of `input`.
fn submit(recording: &mut Recording, input: Value) {
    let mut inputs = recording.exchanges.iter_mut().filter_map(|exchange| {
        let request = &mut exchange.request;
        let is_submission = request.method == "POST" && request.url.contains("queue.fal.run");
        match &mut request.body {
            Some(Body::Json(input)) if is_submission => Some(input),
            _ => None,
        }
    });
    *inputs.next().expect("a submission") = input;
}

/// Adds a Prompt Node that says `text`, and feeds it to this input.
fn told(film: &mut Film<'_>, text: &str, to: (NodeId, &str)) {
    let prompt = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    film.connect((prompt, "text"), to);
}

fn a_dialogue_is_made_with_a_fal_key_alone(
    studio: &mut dyn Studio,
    bundles: &Path,
    server: &Loopback,
) {
    let film = &mut film(studio, bundles);
    let still = film.add("text_to_image", []);
    told(film, PROMPT, (still, "prompt"));
    film.pin(still, ENDPOINT);
    let resolution = ResolutionChoice::Named(Resolution::new(720).unwrap());
    let video = film.add(
        "image_to_video",
        [
            ("duration", ParamValue::Rational(Rational::whole(4))),
            ("resolution", ParamValue::Resolution(resolution)),
        ],
    );
    told(film, PROMPT, (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.pin(video, ANIMATION_ENDPOINT);

    let (mara, voice) = cast(film, "Mara");
    let recording = bundles.join("mara.wav");
    write(
        &recording,
        SoundLayout::Mono,
        &vec![0.25; 6 * RATE as usize],
    );
    let recording = film.import(&recording);
    refer(film, voice, recording, None);
    let places = [Place::START, Place::At(Rational::whole(2))];
    let mix = film.add("mix", []);
    let mut lines = Vec::new();
    for (at, text) in LINES.into_iter().enumerate() {
        let speech = film.add("text_to_speech", [("voice", ParamValue::Voice(Some(mara)))]);
        told(film, text, (speech, "text"));
        film.pin(speech, SPEECH_ENDPOINT);
        let heard_on = format!("audio_{}", at + 1);
        film.connect((speech, "audio"), (mix, &heard_on));
        let place = Some(ParamValue::Place(places[at]));
        film.set_param(mix, &format!("{heard_on}_place"), place);
        lines.push(speech);
    }
    // Only Mara is seen, when the second line is due.
    let seen = film.add("mix", []);
    for (at, line) in lines.iter().enumerate() {
        let heard_on = format!("audio_{}", at + 1);
        film.connect((*line, "audio"), (seen, &heard_on));
        let place = Some(ParamValue::Place(places[at]));
        film.set_param(seen, &format!("{heard_on}_place"), place);
    }
    film.set_param(seen, "audio_1_silenced", Some(ParamValue::Bool(true)));
    let lips = film.add("lip_sync", []);
    film.connect((video, "video"), (lips, "video"));
    film.connect((seen, "audio"), (lips, "audio"));
    film.set_only_output(lips);
    film.set_output(mix);

    let chosen = compiled(film, lips);
    assert_eq!(chosen.endpoint.unwrap().id.0, CHEAPER_LIP_SYNC_ENDPOINT);
    film.pin(lips, LIP_SYNC_ENDPOINT);
    let chosen = compiled(film, lips);
    // Four seconds at $8 a minute.
    assert_eq!(chosen.cost.unwrap().to_string(), "$0.533333334");
    let asked = needs(film);
    assert!(server.requests().is_empty(), "nothing leaves before");
    film.start(agreeing_to(asked)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);

    let outputs = film.newest_take();
    assert_eq!(outputs.len(), 2, "the video and the Dialogue");
    let specs: Vec<_> = film.assets().into_iter().map(|(spec, _)| spec).collect();
    let moved = specs.iter().find(|spec| spec.size().is_some());
    let moved = video_spec(moved.expect("the video"));
    assert_eq!((moved.width, moved.height), (160, 90));
    assert_eq!(moved.duration, Rational::whole(4));
    let sounds = specs.iter().filter_map(MediaSpec::sound);
    let longest = sounds.map(|sound| sound.duration).max().unwrap();
    assert!(longest > Rational::whole(2), "the second line is in it");

    // The video is the one that was made of the still, without a sound.
    let made = tempfile::tempdir().unwrap();
    let copy = made.path().join("copy.webm");
    let [uploaded] = &copies(server)[..] else {
        panic!("expected one video");
    };
    std::fs::write(&copy, uploaded).unwrap();
    let (_, frames) = decode(&copy, PixelFormat::Nv12);
    assert_eq!(frames.len(), 96);
    assert_eq!((frames[0].width, frames[0].height), (160, 90));

    // The line is where it is in the Dialogue, with silence to the end of the
    // video.
    let line = sent(server, "PUT", ".wav").pop().unwrap();
    let sound = made.path().join("line.wav");
    std::fs::write(&sound, &line.body).unwrap();
    let heard = read(&sound, SoundLayout::Mono);
    assert_eq!(heard.len(), 4 * RATE as usize);
    let is_heard = |sample: &f32| *sample != 0.0;
    let start = heard.iter().position(is_heard).unwrap();
    let end = heard.iter().rposition(is_heard).unwrap();
    let due = 2 * RATE as usize;
    assert!((due..due + 100).contains(&start), "{start}");
    assert!((due + 1000..due + RATE as usize).contains(&end), "{end}");

    let [request] = &sent(server, "POST", LIP_SYNC_ENDPOINT)[..] else {
        panic!("expected one submission");
    };
    let input: Value = serde_json::from_slice(&request.body).unwrap();
    let at = |part| {
        let put = sent(server, "PUT", part).pop().unwrap();
        put.url.as_str().split('?').next().unwrap().to_owned()
    };
    let expected = json!({
        "video_url": at(".webm"),
        "audio_url": at(".wav"),
        "sync_mode": "silence",
    });
    assert_eq!(input, expected);
}

#[test]
fn a_dialogue_is_made_with_a_fal_key_alone_in_process() {
    in_process(server(), a_dialogue_is_made_with_a_fal_key_alone);
}

#[test]
fn a_dialogue_is_made_with_a_fal_key_alone_over_json_rpc() {
    over_json_rpc(server(), a_dialogue_is_made_with_a_fal_key_alone);
}

/// A picture or a video of one grey Frame of this size, in `dir`.
fn of_one_frame(dir: &Path, (width, height): (u32, u32), is_video: bool) -> PathBuf {
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Full,
    };
    let frame = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color,
        data: vec![90; PixelFormat::Rgb8.frame_len(width, height)],
    };
    let file = dir.join(format!("{width}x{height}"));
    if !is_video {
        let file = file.with_extension("png");
        Writer::new().write_still(&file, &frame).unwrap();
        return file;
    }
    let file = file.with_extension("mkv");
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width,
        height,
        frame_rate: Rational::whole(1),
        format: PixelFormat::Rgb8,
        color,
    };
    let mut sink = Writer::new().create(&file, &encoding).unwrap();
    sink.write_frame(&frame).unwrap();
    sink.finish().unwrap();
    file
}

/// `seconds` of sound in `dir`.
fn sound(dir: &Path, layout: SoundLayout, seconds: u32) -> PathBuf {
    let file = dir.join(format!("{seconds}.wav"));
    let samples = (RATE * seconds) as usize * layout.channels();
    write(&file, layout, &vec![0.25; samples]);
    file
}

/// Control Maps are made smaller before they go out. Lips stay in their own
/// size.
#[tokio::test]
async fn a_video_is_as_large_when_its_lips_are_moved() {
    let dir = tempfile::tempdir().unwrap();
    let size = (2560, 1440);
    let video = of_one_frame(dir.path(), size, true);
    let line = sound(dir.path(), SoundLayout::Mono, 1);
    let server = Loopback::replay([upload_of_a_video().0, upload_of_a_sound().0]);
    let request = JobRequest::LipSync {
        video: media(&video),
        audio: media(&line),
        seed: 0,
    };

    refused(&server, LIP_SYNC_ENDPOINT, &request, &[&video, &line]).await;

    let copy = dir.path().join("copy.webm");
    std::fs::write(&copy, copies(&server).remove(0)).unwrap();
    let (spec, frames) = decode(&copy, PixelFormat::Nv12);
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].width, frames[0].height), size);
    assert_eq!(video_spec(&spec).frame_rate, Rational::whole(1));
}

/// A file may say that it has thirty Frames a second where most are missing. It
/// is not over sooner for that, nor are the others early.
#[tokio::test]
async fn a_video_whose_rate_varies_lasts_as_long_when_its_lips_are_moved() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("phone.mkv");
    write_greys(&video, &[0, 500, 600, 700], 2000);
    let line = sound(dir.path(), SoundLayout::Mono, 1);
    let server = Loopback::replay([upload_of_a_video().0, upload_of_a_sound().0]);
    let mut given = media(&video);
    if let MediaSpec::Video(spec) = &mut given.spec {
        spec.frame_rate = Rational::whole(10);
    }
    let request = JobRequest::LipSync {
        video: given,
        audio: media(&line),
        seed: 0,
    };

    refused(&server, LIP_SYNC_ENDPOINT, &request, &[&video, &line]).await;

    let copy = dir.path().join("copy.webm");
    std::fs::write(&copy, copies(&server).remove(0)).unwrap();
    let (spec, frames) = decode(&copy, PixelFormat::Rgb8);
    assert_eq!(video_spec(&spec).duration, Rational::whole(2));
    assert_eq!(frames.len(), 20);
    for (index, frame) in frames.iter().enumerate() {
        let shown = match index {
            0..5 => 0,
            5 => 1,
            6 => 2,
            _ => 3,
        };
        let middle = frame.data[(24 * 64 + 32) * 3];
        let off = middle.abs_diff(grey(shown));
        assert!(off <= 4, "Frame {index} is {middle}, not {}", grey(shown));
    }
}

/// Submits `request`, whose answer is that it is no request. What was uploaded
/// before that is all there is to see.
async fn refused(server: &Loopback, endpoint: &str, request: &JobRequest, files: &[&Path]) {
    server.script("queue.fal.run", [Fault::status(422, [])]);
    let provider = fal(server.port());
    let workspace = Workspace::with_inputs(files);
    let endpoint = common::local::endpoint(&*provider, endpoint);
    let refused = provider.submit(&endpoint, request, &workspace.workspace);
    assert!(refused.await.is_err());
}

/// A line of some minutes is more than OmniHuman takes as it is. It goes with
/// one channel, and with fewer samples if that isn't enough.
#[tokio::test]
async fn a_long_line_is_made_to_fit() {
    for (seconds, layout, sent_as) in [
        (70, SoundLayout::Stereo, (2, 48_000)),
        (90, SoundLayout::Stereo, (1, 48_000)),
        (200, SoundLayout::Mono, (1, 24_000)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (image, line) = (picture(), sound(dir.path(), layout, seconds));
        let (pictures, _) = uploads(&[std::fs::read(&image).unwrap()]);
        let server = Loopback::replay([pictures, upload_of_a_sound().0]);
        let request = JobRequest::TalkingVideo {
            image: media(&image),
            audio: media(&line),
            prompt: None,
            seed: 0,
        };

        refused(&server, TALKING_ENDPOINT, &request, &[&image, &line]).await;

        let [upload] = &sent(&server, "PUT", ".wav")[..] else {
            panic!("expected one sound");
        };
        assert!(upload.body.len() <= 15_000_000, "{seconds} s");
        let file = dir.path().join("sent.wav");
        std::fs::write(&file, &upload.body).unwrap();
        let MediaSpec::Audio(spec) = media(&file).spec else {
            panic!("expected a sound");
        };
        assert_eq!((spec.channels, spec.sample_rate), sent_as, "{seconds} s");
        assert_eq!(spec.duration, Rational::whole(seconds.into()));
    }
}

/// What is past the limits of `endpoint`, which is the only one left.
fn unmet(film: &mut Film<'_>, node: NodeId, endpoint: &str) -> LimitUnmet {
    film.pin(node, endpoint);
    match &refusals(film)[..] {
        [CompileError::LimitUnmet { unmet, .. }] => unmet.clone(),
        other => panic!("expected LimitUnmet, got {other:?}"),
    }
}

fn a_node(film: &mut Film<'_>, node_type: &str, inputs: [(&str, &Path); 2]) -> NodeId {
    film.owner = film.create_shot(node_type).into();
    let node = film.add(node_type, []);
    for (input, file) in inputs {
        let given = source(film, file);
        film.connect((given, "media"), (node, input));
    }
    film.set_output(node);
    node
}

/// Compile knows all of it, so nothing is uploaded in vain.
fn what_is_past_a_limit_is_told_before(studio: &mut dyn Studio, bundles: &Path, server: &Loopback) {
    let film = &mut film(studio, bundles);
    let [short, line, long] = [1, 5, 31].map(|seconds| sound(bundles, SoundLayout::Mono, seconds));

    let image = picture();
    let talking = a_node(
        film,
        "talking_video",
        [("image", &image), ("audio", &short)],
    );
    // OmniHuman 2 takes no line of a second, and 1.5 none of half a minute.
    let chosen = compiled(film, talking);
    assert_eq!(chosen.endpoint.unwrap().id.0, SHORT_TALKING_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().to_string(), "$0.16");
    let too_short = LimitUnmet::SoundTooShort {
        given: Rational::whole(1),
        shortest: Rational::new(81, 20).unwrap(),
    };
    assert_eq!(unmet(film, talking, TALKING_ENDPOINT), too_short);
    let talking = a_node(film, "talking_video", [("image", &image), ("audio", &long)]);
    let chosen = compiled(film, talking);
    assert_eq!(chosen.endpoint.unwrap().id.0, TALKING_ENDPOINT);
    assert_eq!(chosen.cost.unwrap().to_string(), "$3.255");
    let why = unmet(film, talking, SHORT_TALKING_ENDPOINT);
    assert!(matches!(why, LimitUnmet::SoundTooLong { .. }), "{why}");
    let small = of_one_frame(bundles, (200, 200), false);
    let talking = a_node(film, "talking_video", [("image", &small), ("audio", &line)]);
    let why = unmet(film, talking, TALKING_ENDPOINT);
    assert!(matches!(why, LimitUnmet::PictureSides { .. }), "{why}");

    let large = of_one_frame(bundles, (4100, 64), true);
    a_node(film, "lip_sync", [("video", &large), ("audio", &short)]);
    for endpoint in [LIP_SYNC_ENDPOINT, CHEAPER_LIP_SYNC_ENDPOINT] {
        let unmet = LimitUnmet::PictureSides {
            given: Format::new(4100, 64).unwrap(),
            fewest: 1,
            most: 4096,
        };
        assert_eq!(
            why_not(film, endpoint),
            RejectionReason::LimitUnmet { unmet }
        );
    }
    let square = of_one_frame(bundles, (2400, 2400), true);
    let lips = a_node(film, "lip_sync", [("video", &square), ("audio", &short)]);
    let why = unmet(film, lips, LIP_SYNC_ENDPOINT);
    assert!(
        matches!(why, LimitUnmet::PictureShorterSide { most: 2160, .. }),
        "{why}"
    );

    film.owner = film.create_shot("Driven").into();
    let driven = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(2)))],
    );
    told(film, PROMPT, (driven, "prompt"));
    let heard = source(film, &short);
    film.connect((heard, "media"), (driven, "audio"));
    film.set_output(driven);
    let chosen = compiled(film, driven);
    assert_eq!(chosen.endpoint.unwrap().id.0, DRIVEN_ENDPOINT);
    assert!(server.requests().is_empty());
}

#[test]
fn what_is_past_a_limit_is_told_before_in_process() {
    in_process(Loopback::replay([]), what_is_past_a_limit_is_told_before);
}

#[test]
fn what_is_past_a_limit_is_told_before_over_json_rpc() {
    over_json_rpc(Loopback::replay([]), what_is_past_a_limit_is_told_before);
}
