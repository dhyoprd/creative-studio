//! Ticket #278: a still that says a line, through the Command/Event API against
//! the test Provider, whose frames say which image and which sound they were
//! sent. The main walk runs in process and over JSON-RPC.

mod common;

use std::path::Path;

use common::blob;
use common::faces::still_of;
use common::film::Film;
use common::jobs::decode;
use common::sounds::{
    RATE, compiled, in_process_from_the_cloud, over_json_rpc_from_the_cloud, read, refusals,
    source, write,
};
use common::spoken::{agreeing_to, in_16_bits, needs};
use common::studio::Studio;
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    Aspect, BlobHash, CharacterReference, CompileError, EndpointId, Format, LimitUnmet, MediaSpec,
    NodeId, ParamValue, PixelFormat, Rational, RunNeed, SoundLayout, TakeOutput, VideoSound,
    VideoSpec, VoiceChoice,
};
use studio_ml::test_provider::{
    InputStamp, LONGEST_TALKING, TALKING_SHAPES, TALKING_VIDEO_ENDPOINT, TONE_LEVEL,
    read_input_stamp,
};

/// 24 characters, which the test Provider says in 1.2 seconds.
const LINE: &str = "We have to leave tonight";

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

/// A Prompt Node that says `text`.
fn prompt(film: &mut Film<'_>, text: &str) -> NodeId {
    film.add("prompt", [("text", ParamValue::Text(text.to_owned()))])
}

/// Somebody who says `text`.
fn spoken(film: &mut Film<'_>, text: &str) -> NodeId {
    let voice = film.create_voice("Mara");
    film.bind(voice, "bo-1");
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let text = prompt(film, text);
    let speech = film.add("text_to_speech", [("voice", voice)]);
    film.connect((text, "text"), (speech, "text"));
    speech
}

/// A Talking video Node fed by these outputs, which the owner puts out.
fn talking(film: &mut Film<'_>, image: (NodeId, &str), audio: (NodeId, &str)) -> NodeId {
    let talks = film.add("talking_video", []);
    film.connect(image, (talks, "image"));
    film.connect(audio, (talks, "audio"));
    film.set_output(talks);
    talks
}

/// Runs the owner, agreeing to `items`, and returns what its newest Take holds.
fn take(film: &mut Film<'_>, items: Vec<RunNeed>) -> Vec<TakeOutput> {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    film.newest_take()
}

/// What `node` made for the Take that holds `outputs`, and its content.
fn made(film: &mut Film<'_>, outputs: &[TakeOutput], node: NodeId) -> (MediaSpec, BlobHash) {
    let output = outputs.iter().find(|output| output.node == node).unwrap();
    let assets = film.snapshot().project.assets;
    let asset = assets.iter().find(|asset| asset.id == output.asset);
    let asset = asset.unwrap();
    (asset.spec.clone(), asset.blob)
}

fn video_spec(spec: &MediaSpec) -> &VideoSpec {
    match spec {
        MediaSpec::Video(video) => video,
        other => panic!("expected a video, got {other:?}"),
    }
}

/// Whether every frame of the video `made` says that it was sent `image` and
/// the samples `sound`, as 16-bit WAV.
fn was_sent(bundles: &Path, made: &BlobHash, image: &BlobHash, sound: &[f32]) -> bool {
    let sent = BlobHash::of(&in_16_bits(sound));
    let stamp = Some(InputStamp::synced(image, &sent));
    let file = blob(&bundles.join("Lighthouse.studio"), &made.to_hex());
    let (_, frames) = decode(&file, PixelFormat::Nv12);
    frames.iter().all(|frame| read_input_stamp(frame) == stamp)
}

fn a_generated_still_says_a_spoken_line(studio: &mut dyn Studio, bundles: &Path) {
    let bundle = bundles.join("Lighthouse.studio");
    let film = &mut film(studio, bundles);
    let of = prompt(film, "Mara at the door");
    let still = film.add("text_to_image", []);
    film.connect((of, "text"), (still, "prompt"));
    let speech = spoken(film, LINE);
    let talks = talking(film, (still, "image"), (speech, "audio"));
    let how = prompt(film, "She looks over her shoulder");
    film.connect((how, "text"), (talks, "prompt"));
    for node in [still, speech] {
        film.set_output(node);
    }

    // Nobody knows yet how long the line is, and it is priced by that.
    let before = compiled(film, talks);
    let cost = before.cost.unwrap().to_string();
    assert_eq!(cost, "at least $0.00");
    assert_eq!(
        before.endpoint.as_ref().unwrap().id.0,
        TALKING_VIDEO_ENDPOINT
    );
    let open = vec![RunNeed::OpenCost { node: talks }];
    assert_eq!(needs(film), open);
    let outputs = take(film, open);

    let (_, image) = made(film, &outputs, still);
    let (line, line_blob) = made(film, &outputs, speech);
    let (result, result_blob) = made(film, &outputs, talks);
    let result = video_spec(&result);
    assert_eq!((result.width, result.height), (128, 96), "as the image is");
    let length = Rational::new(6, 5).unwrap();
    assert_eq!(line.sound().unwrap().duration, length);
    let frame = result.frame_rate.recip().unwrap();
    let longest = length.checked_add(frame).unwrap();
    assert!(result.duration >= length && result.duration < longest);

    let line = read(&blob(&bundle, &line_blob.to_hex()), SoundLayout::Mono);
    assert!(was_sent(bundles, &result_blob, &image, &line));
    assert!(matches!(result.sound, Some(VideoSound::Heard(_))));
    let heard = read(&blob(&bundle, &result_blob.to_hex()), SoundLayout::Mono);
    let loudest = heard.iter().fold(0.0_f32, |most, s| most.max(s.abs()));
    assert!(loudest > TONE_LEVEL / 2.0, "the line is in the video too");

    // Now it is known. That changes the estimate alone.
    let after = compiled(film, talks);
    assert_eq!(after.cost.unwrap().to_string(), "$0.12");
    assert_eq!(after.key, before.key);
}

#[test]
fn a_generated_still_says_a_spoken_line_in_process() {
    in_process_from_the_cloud(a_generated_still_says_a_spoken_line);
}

#[test]
fn a_generated_still_says_a_spoken_line_over_json_rpc() {
    over_json_rpc_from_the_cloud(a_generated_still_says_a_spoken_line);
}

fn the_reference_of_a_character_talks_once_the_user_agrees(
    studio: &mut dyn Studio,
    bundles: &Path,
) {
    let film = &mut film(studio, bundles);
    let photo = still_of(bundles, "mara", (96, 160), &[]);
    let recording = bundles.join("mara.wav");
    let samples = vec![0.25; RATE as usize];
    write(&recording, SoundLayout::Mono, &samples);

    let image = source(film, &photo);
    let asset = film.snapshot().project.assets[0].id;
    let character = film.create_character("Mara");
    let crop = None;
    film.send(Command::SetCharacterReferences {
        project: film.project,
        character,
        references: vec![CharacterReference { asset, crop }],
    });
    let sound = source(film, &recording);
    let talks = talking(film, (image, "media"), (sound, "media"));
    assert_eq!(compiled(film, talks).cost.unwrap().to_string(), "$0.10");

    let consent = vec![RunNeed::MediaConsent {
        endpoint: EndpointId(TALKING_VIDEO_ENDPOINT.to_owned()),
        terms: None,
    }];
    assert_eq!(needs(film), consent);
    let outputs = take(film, consent);
    let (result, result_blob) = made(film, &outputs, talks);
    let result = video_spec(&result);
    assert_eq!((result.width, result.height), (96, 160));
    assert_eq!(result.duration, Rational::whole(1));
    let image = BlobHash::of(&std::fs::read(&photo).unwrap());
    assert!(was_sent(bundles, &result_blob, &image, &samples));
}

#[test]
fn the_reference_of_a_character_talks_once_the_user_agrees_in_process() {
    in_process_from_the_cloud(the_reference_of_a_character_talks_once_the_user_agrees);
}

fn images_and_sounds_are_held_to_what_the_endpoint_takes(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let wide = still_of(bundles, "wide", (320, 96), &[]);
    let recording = bundles.join("long.wav");
    write(
        &recording,
        SoundLayout::Mono,
        &vec![0.25; RATE as usize * 9 / 2],
    );
    let refused = |node, unmet| {
        let endpoint = EndpointId(TALKING_VIDEO_ENDPOINT.to_owned());
        CompileError::LimitUnmet {
            node,
            endpoint,
            unmet,
        }
    };

    let image = source(film, &wide);
    let speech = spoken(film, &LINE.repeat(4));
    let talks = talking(film, (image, "media"), (speech, "audio"));
    film.pin(talks, TALKING_VIDEO_ENDPOINT);
    let [narrowest, widest] = TALKING_SHAPES.map(|(w, h)| Aspect::new(w, h).unwrap());
    let shape = LimitUnmet::PictureShape {
        given: Format::new(320, 96).unwrap(),
        narrowest,
        widest,
    };
    assert_eq!(refusals(film), [refused(talks, shape)]);

    let shot = film.create_shot("Too long");
    film.turn_to(shot);
    let photo = still_of(bundles, "mara", (96, 160), &[]);
    let image = source(film, &photo);
    let sound = source(film, &recording);
    let talks = talking(film, (image, "media"), (sound, "media"));
    film.pin(talks, TALKING_VIDEO_ENDPOINT);
    let too_long = LimitUnmet::SoundTooLong {
        given: Rational::new(9, 2).unwrap(),
        longest: Rational::whole(LONGEST_TALKING),
    };
    assert_eq!(refusals(film), [refused(talks, too_long)]);

    // How long a line is shows only once it is spoken. Nothing is paid for
    // what can't be done with it.
    let shot = film.create_shot("Not known yet");
    film.turn_to(shot);
    let image = source(film, &photo);
    let text = prompt(film, &LINE.repeat(4));
    let voice = film.snapshot().project.voices[0].id;
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let speech = film.add("text_to_speech", [("voice", voice)]);
    film.connect((text, "text"), (speech, "text"));
    let talks = talking(film, (image, "media"), (speech, "audio"));
    let consent = needs(film);
    film.start(agreeing_to(consent)).unwrap();
    let (outcome, _) = film.finish();
    assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
    let ran = Vec::from_iter(film.jobs().iter().filter_map(|job| job.node));
    assert!(ran.contains(&speech) && !ran.contains(&talks), "{ran:?}");
    let errors = refusals(film);
    let said = errors[0].to_string();
    assert!(said.contains("at most 4 s of sound, not 24/5 s"), "{said}");
}

#[test]
fn images_and_sounds_are_held_to_what_the_endpoint_takes_in_process() {
    in_process_from_the_cloud(images_and_sounds_are_held_to_what_the_endpoint_takes);
}
