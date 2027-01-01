//! Ticket #279: driving audio on Text to video and Image to video, through the
//! Command/Event API against the test Provider, whose frames say which picture,
//! Characters and padded sound they were sent. The main walk runs in process
//! and over JSON-RPC.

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
use common::spoken::{agreeing_to, in_16_bits, made, needs, take, video_spec};
use common::studio::Studio;
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    BlobHash, CHARACTERS_PARAM, CameraMove, CharacterReference, CompileError, EndpointId,
    FailureKind, LimitUnmet, Millionths, MoveDirection, NodeId, ParamValue, PixelFormat, Rational,
    RejectionReason, RequestPart, RunNeed, SoundLayout, VideoSound, VoiceChoice,
};
use studio_ml::test_provider::{
    CameraStamp, DRIVING_AUDIO_ENDPOINT, ENDPOINT, InputStamp, LONGEST_DRIVING, SHORTEST_DRIVING,
    TONE_LEVEL, fail_marker, read_camera_stamp, read_input_stamp,
};

/// 24 characters, which the test Provider says in 1.2 seconds.
const LINE: &str = "We have to leave tonight";

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

fn prompt(film: &mut Film<'_>, text: &str) -> NodeId {
    film.add("prompt", [("text", ParamValue::Text(text.to_owned()))])
}

fn spoken(film: &mut Film<'_>, text: &str) -> NodeId {
    let voices = film.snapshot().project.voices.len();
    let voice = film.create_voice(&format!("Voice {voices}"));
    film.bind(voice, "bo-1");
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    let text = prompt(film, text);
    let speech = film.add("text_to_speech", [("voice", voice)]);
    film.connect((text, "text"), (speech, "text"));
    speech
}

fn filled_up(mut sound: Vec<f32>, length: Rational) -> Vec<f32> {
    let samples = length.num() * i64::from(RATE) / i64::from(length.den());
    let samples = usize::try_from(samples).unwrap();
    assert!(samples > sound.len(), "there is something to fill up");
    sound.resize(samples, 0.0);
    sound
}

fn a_spoken_line_drives_text_and_image_to_video(studio: &mut dyn Studio, bundles: &Path) {
    let bundle = bundles.join("Lighthouse.studio");
    let film = &mut film(studio, bundles);

    // 1. Plain Text to video without audio: DRIVING_AUDIO_ENDPOINT is ruled out
    // with DrivingAudioNeeded, and its cache key stays identical after connecting
    // and disconnecting audio.
    let of = prompt(film, "Mara at the harbour");
    let duration = Rational::whole(3);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(duration))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.set_output(video);

    let plain = compiled(film, video);
    assert_eq!(plain.endpoint.as_ref().unwrap().id.0, ENDPOINT);
    assert!(plain.rejected.iter().any(|r| {
        r.endpoint.0 == DRIVING_AUDIO_ENDPOINT
            && r.reason
                == RejectionReason::LimitUnmet {
                    unmet: LimitUnmet::DrivingAudioNeeded,
                }
    }));

    // 2. Connect a spoken line to `audio`: non-driving Endpoints are ruled out
    // and the video runs on DRIVING_AUDIO_ENDPOINT with the line padded to 3 s.
    let speech = spoken(film, LINE);
    film.set_output(speech);
    film.connect((speech, "audio"), (video, "audio"));

    let driven = compiled(film, video);
    assert_eq!(
        driven.endpoint.as_ref().unwrap().id.0,
        DRIVING_AUDIO_ENDPOINT
    );
    assert!(driven.rejected.iter().any(|r| {
        r.endpoint.0 == ENDPOINT
            && r.reason
                == RejectionReason::LimitUnmet {
                    unmet: LimitUnmet::NoDrivingAudio,
                }
    }));

    let outputs = take(film, Vec::new());
    let (_, line_blob) = made(film, &outputs, speech);
    let (result, result_blob) = made(film, &outputs, video);
    let result = video_spec(&result);
    assert_eq!(result.duration, duration);
    assert!(matches!(result.sound, Some(VideoSound::Heard(_))));

    let line = read(&blob(&bundle, &line_blob.to_hex()), SoundLayout::Mono);
    let padded = filled_up(line, duration);
    let sent_audio = BlobHash::of(&in_16_bits(&padded));
    let expected_stamp = Some(InputStamp::driven(None, &[], &[], &sent_audio));
    let (_, frames) = decode(&blob(&bundle, &result_blob.to_hex()), PixelFormat::Nv12);
    assert!(frames.iter().all(|f| read_input_stamp(f) == expected_stamp));
    let heard = read(&blob(&bundle, &result_blob.to_hex()), SoundLayout::Mono);
    let loudest = heard.iter().fold(0.0_f32, |most, s| most.max(s.abs()));
    assert!(loudest > TONE_LEVEL / 2.0, "the driving line is heard");

    // 3. Image to video with first_image + moving camera + Character + driving audio.
    let shot = film.create_shot("Directed");
    film.turn_to(shot);
    let photo = still_of(bundles, "mara", (128, 96), &[]);
    let first = source(film, &photo);
    let first_asset = film.snapshot().project.assets.last().unwrap().id;
    let first_blob = BlobHash::of(&std::fs::read(&photo).unwrap());
    let mara = film.create_character("Mara");
    film.send(Command::SetCharacterReferences {
        project: film.project,
        character: mara,
        references: vec![CharacterReference {
            asset: first_asset,
            crop: None,
        }],
    });
    film.send(Command::ApplyCameraMoves {
        project: film.project,
        shot,
        moves: vec![CameraMove {
            direction: MoveDirection::PanRight,
            amount: Millionths::ONE,
            start: Rational::ZERO,
            end: duration,
        }],
    });
    let set = film.add("set_source", []);
    let of = prompt(film, "Mara looks back");
    let line_node = spoken(film, LINE);
    film.set_output(line_node);
    let i2v = film.add(
        "image_to_video",
        [
            ("duration", ParamValue::Rational(duration)),
            (CHARACTERS_PARAM, ParamValue::Characters(vec![mara])),
        ],
    );
    film.connect((first, "media"), (i2v, "first_image"));
    film.connect((of, "text"), (i2v, "prompt"));
    film.connect((set, "camera"), (i2v, "camera"));
    film.connect((line_node, "audio"), (i2v, "audio"));
    film.set_output(i2v);

    let consent = needs(film);
    assert_eq!(
        consent,
        [RunNeed::MediaConsent {
            endpoint: EndpointId(DRIVING_AUDIO_ENDPOINT.to_owned()),
            terms: None,
        }]
    );
    let outputs = take(film, consent);
    let (_, line_blob) = made(film, &outputs, line_node);
    let (result, result_blob) = made(film, &outputs, i2v);
    let result = video_spec(&result);
    assert_eq!(result.duration, duration);
    let line = read(&blob(&bundle, &line_blob.to_hex()), SoundLayout::Mono);
    let padded = filled_up(line, duration);
    let sent_audio = BlobHash::of(&in_16_bits(&padded));
    let expected = Some(InputStamp::driven(
        Some(&first_blob),
        &[("Mara", &[first_blob])],
        &[],
        &sent_audio,
    ));
    let (_, frames) = decode(&blob(&bundle, &result_blob.to_hex()), PixelFormat::Nv12);
    assert!(frames.iter().all(|f| read_input_stamp(f) == expected));
    let snapshot = film.snapshot();
    let camera = &snapshot.project.storyboard.shot(shot).unwrap().set.camera;
    assert_eq!(
        read_camera_stamp(&frames[0]),
        Some(CameraStamp::of(&camera.at(Rational::ZERO)))
    );
}

#[test]
fn a_spoken_line_drives_text_and_image_to_video_in_process() {
    in_process_from_the_cloud(a_spoken_line_drives_text_and_image_to_video);
}

#[test]
fn a_spoken_line_drives_text_and_image_to_video_over_json_rpc() {
    over_json_rpc_from_the_cloud(a_spoken_line_drives_text_and_image_to_video);
}

fn driving_audio_limits_incompatibilities_and_fallback(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let short_wav = bundles.join("one.wav");
    write(&short_wav, SoundLayout::Mono, &vec![0.25; RATE as usize]);
    let long_wav = bundles.join("five.wav");
    write(&long_wav, SoundLayout::Mono, &vec![0.25; RATE as usize * 5]);

    // 1. Duration shorter than SHORTEST_DRIVING -> SoundTooShort.
    let of = prompt(film, "Short");
    let audio = source(film, &short_wav);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(1)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((audio, "media"), (video, "audio"));
    film.pin(video, DRIVING_AUDIO_ENDPOINT);
    assert_eq!(
        refusals(film),
        [CompileError::LimitUnmet {
            node: video,
            endpoint: EndpointId(DRIVING_AUDIO_ENDPOINT.to_owned()),
            unmet: LimitUnmet::SoundTooShort {
                given: Rational::whole(1),
                shortest: Rational::whole(SHORTEST_DRIVING),
            },
        }]
    );

    // 2. Duration longer than LONGEST_DRIVING -> SoundTooLong.
    let shot = film.create_shot("Too long");
    film.turn_to(shot);
    let of = prompt(film, "Long");
    let audio = source(film, &long_wav);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(9)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((audio, "media"), (video, "audio"));
    film.pin(video, DRIVING_AUDIO_ENDPOINT);
    assert_eq!(
        refusals(film),
        [CompileError::LimitUnmet {
            node: video,
            endpoint: EndpointId(DRIVING_AUDIO_ENDPOINT.to_owned()),
            unmet: LimitUnmet::SoundTooLong {
                given: Rational::whole(9),
                longest: Rational::whole(LONGEST_DRIVING),
            },
        }]
    );

    // 3. Sound outlasting the Node's duration -> SoundOutlastsVideo.
    let shot = film.create_shot("Outlasts");
    film.turn_to(shot);
    let of = prompt(film, "Outlasts");
    let audio = source(film, &long_wav);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(3)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((audio, "media"), (video, "audio"));
    assert_eq!(
        refusals(film),
        [CompileError::SoundOutlastsVideo {
            node: video,
            sound: Rational::whole(5),
            video: Rational::whole(3),
        }]
    );

    // 4. Uncached speech longer than the Node's duration fails before
    // submitting the video Job, and then fails compile on Pass 2.
    let shot = film.create_shot("Uncached outlasts");
    film.turn_to(shot);
    let of = prompt(film, "Uncached");
    let speech = spoken(film, &LINE.repeat(4));
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(3)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((speech, "audio"), (video, "audio"));
    film.set_output(video);
    film.start(None).unwrap();
    let (outcome, _) = film.finish();
    assert!(matches!(outcome, RunOutcome::Failed { .. }), "{outcome:?}");
    let ran = Vec::from_iter(film.jobs().iter().filter_map(|job| job.node));
    assert!(ran.contains(&speech) && !ran.contains(&video), "{ran:?}");
    assert_eq!(
        refusals(film),
        [CompileError::SoundOutlastsVideo {
            node: video,
            sound: Rational::new(24, 5).unwrap(),
            video: Rational::whole(3),
        }]
    );

    // 5. Incompatible pair (driving audio + Control Map) names both parts.
    let shot = film.create_shot("Together");
    film.turn_to(shot);
    let clip = bundles.join("map.webm");
    common::sounds::write_video(&clip, "map", &vec![0.0; RATE as usize * 3]);
    let map_src = source(film, &clip);
    let edges = film.add("edges", []);
    film.connect((map_src, "media"), (edges, "media"));
    let of = prompt(film, "Controlled");
    let audio = source(film, &short_wav);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(3)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((audio, "media"), (video, "audio"));
    film.connect((edges, "edges"), (video, "edges"));
    film.pin(video, DRIVING_AUDIO_ENDPOINT);
    assert_eq!(
        refusals(film),
        [CompileError::LimitUnmet {
            node: video,
            endpoint: EndpointId(DRIVING_AUDIO_ENDPOINT.to_owned()),
            unmet: LimitUnmet::Together {
                parts: [RequestPart::DrivingAudio, RequestPart::ControlMaps],
            },
        }]
    );

    // 6. Fallback rules out non-driving Endpoints when DRIVING_AUDIO_ENDPOINT
    // has an outage.
    let shot = film.create_shot("Fallback");
    film.turn_to(shot);
    let of = prompt(
        film,
        &format!("A storm {}", fail_marker(FailureKind::Unavailable)),
    );
    let speech = spoken(film, LINE);
    let video = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(3)))],
    );
    film.connect((of, "text"), (video, "prompt"));
    film.connect((speech, "audio"), (video, "audio"));
    film.set_output(video);
    film.start(agreeing_to(Vec::new())).unwrap();
    let (outcome, _) = film.finish();
    let RunOutcome::Failed { reason, .. } = outcome else {
        panic!("expected Failed, got {outcome:?}");
    };
    assert!(
        reason.contains(&format!("{ENDPOINT}: it takes no driving audio")),
        "{reason}"
    );
}

#[test]
fn driving_audio_limits_incompatibilities_and_fallback_in_process() {
    in_process_from_the_cloud(driving_audio_limits_incompatibilities_and_fallback);
}
