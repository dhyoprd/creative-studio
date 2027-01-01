//! Ticket #277: the lips in a video moving to a line, through the Command/Event
//! API against the test Provider, whose frames say which video and which sound
//! they were sent. The main walk runs in process and over JSON-RPC.

mod common;

use std::path::Path;

use common::film::Film;
use common::headless::Headless;
use common::jobs::decode;
use common::sounds::{RATE, compiled, read, refusals, source, write, write_video};
use common::spoken::{agreeing_to, in_16_bits, needs};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::RunOutcome;
use studio_core::{
    BlobHash, ClipSource, CompileError, DagNode, EndpointId, LimitUnmet, MediaSpec, NodeId,
    ParamValue, PixelFormat, Rational, RunNeed, SoundLayout, TakeOutput, VideoSound, VideoSpec,
    VoiceChoice,
};
use studio_ml::test_provider::{
    ALIGNMENT_ENDPOINT, InputStamp, LIP_SYNC_ENDPOINT, LONGEST_DRIVING_SOUND, LONGEST_LIP_SYNC,
    SHORTEST_DRIVING_SOUND, TONE_LEVEL, read_input_stamp,
};

/// 24 characters, which the test Provider says in 1.2 seconds.
const LINE: &str = "We have to leave tonight";

/// Sound from the test Provider, as if it were in the cloud.
fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.sounds = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-sounds", "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

fn film<'a>(studio: &'a mut dyn Studio, bundles: &Path) -> Film<'a> {
    Film::new(studio, bundles, 24, (128, 96))
}

fn tenths(tenths: i64) -> Rational {
    Rational::new(tenths, 10).unwrap()
}

/// A Prompt Node that says `text`, and what it feeds the `input` of: a
/// `node_type` with these `params`.
fn told<const N: usize>(
    film: &mut Film<'_>,
    text: &str,
    (node_type, input): (&str, &str),
    params: [(&str, ParamValue); N],
) -> [NodeId; 2] {
    let prompt = film.add("prompt", [("text", ParamValue::Text(text.to_owned()))]);
    let node = film.add(node_type, params);
    film.connect((prompt, "text"), (node, input));
    [prompt, node]
}

/// A generated video of so many seconds.
fn filmed(film: &mut Film<'_>, seconds: i64) -> NodeId {
    let duration = ParamValue::Rational(Rational::whole(seconds));
    let of = ("text_to_video", "prompt");
    told(film, "Mara at the door", of, [("duration", duration)])[1]
}

/// Somebody new who says `text`. Returns the Prompt Node too.
fn spoken(film: &mut Film<'_>, text: &str) -> [NodeId; 2] {
    let voices = film.snapshot().project.voices.len();
    let voice = film.create_voice(&format!("Voice {voices}"));
    film.bind(voice, "bo-1");
    let voice = ParamValue::Voice(Some(VoiceChoice::Voice(voice)));
    told(film, text, ("text_to_speech", "text"), [("voice", voice)])
}

/// A Lip-sync Node fed by these outputs.
fn synced(film: &mut Film<'_>, video: (NodeId, &str), audio: (NodeId, &str)) -> NodeId {
    let lips = film.add("lip_sync", []);
    film.connect(video, (lips, "video"));
    film.connect(audio, (lips, "audio"));
    lips
}

/// Runs the owner, agreeing to `items`, and returns what its newest Take holds.
fn take(film: &mut Film<'_>, items: Vec<RunNeed>) -> Vec<TakeOutput> {
    film.start(agreeing_to(items)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    film.newest_take()
}

/// The content of what `node` made for the Take that holds `outputs`, and what
/// it is.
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

/// The samples of `sound` with silence after them, for `length` seconds.
fn filled_up(mut sound: Vec<f32>, length: Rational) -> Vec<f32> {
    let samples = length.num() * i64::from(RATE) / i64::from(length.den());
    let samples = usize::try_from(samples).unwrap();
    assert!(samples > sound.len(), "there is something to fill up");
    sound.resize(samples, 0.0);
    sound
}

fn cost(node: &DagNode) -> String {
    node.cost.unwrap().to_string()
}

fn lips_move_to_a_line_that_is_filled_up(studio: &mut dyn Studio, bundles: &Path) {
    let bundle = bundles.join("Lighthouse.studio");
    let film = &mut film(studio, bundles);
    let video = filmed(film, 2);
    let [prompt, speech] = spoken(film, LINE);
    let lips = synced(film, (video, "video"), (speech, "audio"));
    // It is priced by the line, and lip-sync by the video.
    let aligned = film.add("alignment", []);
    film.connect((speech, "audio"), (aligned, "audio"));
    film.connect((prompt, "text"), (aligned, "text"));
    for node in [video, aligned, lips] {
        film.set_output(node);
    }

    let (before, unaligned) = (compiled(film, lips), compiled(film, aligned));
    assert_eq!(
        compiled(film, speech).sound_length,
        None,
        "nobody knows yet"
    );
    assert_eq!(before.endpoint.as_ref().unwrap().id.0, LIP_SYNC_ENDPOINT);
    assert_eq!(
        (cost(&before), cost(&unaligned)),
        ("$0.10".into(), "at least $0.00".into())
    );
    let open = vec![RunNeed::OpenCost { node: aligned }];
    assert_eq!(needs(film), open);
    let outputs = take(film, open);

    let (given, given_blob) = made(film, &outputs, video);
    let (line, line_blob) = made(film, &outputs, aligned);
    let (result, result_blob) = made(film, &outputs, lips);
    let (given, result) = (video_spec(&given), video_spec(&result));
    assert_eq!((result.width, result.height), (128, 96));
    assert_eq!(
        (result.frame_rate, result.frames),
        (given.frame_rate, given.frames)
    );
    assert_eq!(result.duration, Rational::whole(2));

    // What was sent is the line, and then silence to the end of the video.
    assert_eq!(line.sound().unwrap().duration, tenths(12));
    let line = read(&blob(&bundle, &line_blob.to_hex()), SoundLayout::Mono);
    let sent = filled_up(line.clone(), Rational::whole(2));
    let sent = BlobHash::of(&in_16_bits(&sent));
    let file = blob(&bundle, &result_blob.to_hex());
    let (_, frames) = decode(&file, PixelFormat::Nv12);
    let stamp = Some(InputStamp::synced(&given_blob, &sent));
    assert!(frames.iter().all(|frame| read_input_stamp(frame) == stamp));

    // The video has the line too. The Take has one sound, which is its first
    // that is a sound alone.
    let Some(VideoSound::Heard(sound)) = &result.sound else {
        panic!("expected sound, got {:?}", result.sound);
    };
    assert_eq!(sound.duration, Rational::whole(2));
    let heard = read(&file, SoundLayout::Mono);
    let (said, silence) = heard.split_at(line.len() + RATE as usize / 100);
    let loudest = |samples: &[f32]| samples.iter().fold(0.0_f32, |most, s| most.max(s.abs()));
    assert!(loudest(said) > TONE_LEVEL / 2.0 && loudest(silence) < 0.01);
    let project = film.snapshot().project;
    let of_the_take = project.sound(&ClipSource::following(film.shot)).unwrap();
    assert_eq!(of_the_take.unwrap().blob, line_blob);

    // Now it is known how long the line is. That changes the estimate alone.
    let (after, realigned) = (compiled(film, lips), compiled(film, aligned));
    assert_eq!(compiled(film, speech).sound_length, Some(tenths(12)));
    assert_eq!(cost(&realigned), "$0.012");
    assert_eq!((after.key, realigned.key), (before.key, unaligned.key));
    assert_eq!(realigned.endpoint.unwrap().id.0, ALIGNMENT_ENDPOINT);
}

#[test]
fn lips_move_to_a_line_that_is_filled_up_in_process() {
    in_process(lips_move_to_a_line_that_is_filled_up);
}

#[test]
fn lips_move_to_a_line_that_is_filled_up_over_json_rpc() {
    over_json_rpc(lips_move_to_a_line_that_is_filled_up);
}

fn a_line_that_goes_on_after_the_video_is_never_sent(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let video = filmed(film, 1);
    let [prompt, speech] = spoken(film, LINE);
    let lips = synced(film, (video, "video"), (speech, "audio"));
    film.set_output(lips);

    let both = "the sound is 6/5 s, and the video it is to go with is 1 s";
    let why = film.run_in_vain();
    assert!(why.contains(both), "{why}");
    let ran = Vec::from_iter(film.jobs().iter().filter_map(|job| job.node));
    assert!(!ran.contains(&lips), "nothing is paid for it: {ran:?}");

    // Once the line is there, it is known before a Run.
    let errors = refusals(film);
    let (sound, length) = (tenths(12), Rational::whole(1));
    let too_long = CompileError::SoundTooLong {
        node: lips,
        sound,
        video: length,
    };
    assert_eq!(errors, [too_long]);
    assert!(errors[0].to_string().contains(both), "{}", errors[0]);

    // A shorter line isn't made yet, and fits.
    let shorter = ParamValue::Text("We have to go".to_owned());
    film.set_param(prompt, "text", Some(shorter));
    assert_eq!(compiled(film, speech).sound_length, None);
    assert_eq!(film.run(), RunOutcome::Succeeded);
}

#[test]
fn a_line_that_goes_on_after_the_video_is_never_sent_in_process() {
    in_process(a_line_that_goes_on_after_the_video_is_never_sent);
}

fn the_user_agrees_to_send_the_video_and_the_sound(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let consent = vec![RunNeed::MediaConsent {
        endpoint: EndpointId(LIP_SYNC_ENDPOINT.to_owned()),
        terms: None,
    }];
    let recording = bundles.join("mara.wav");
    write(
        &recording,
        SoundLayout::Mono,
        &vec![0.25; RATE as usize / 2],
    );

    // Their sound on a video that was made for them.
    let (theirs, video) = (source(film, &recording), filmed(film, 1));
    let lips = synced(film, (video, "video"), (theirs, "media"));
    film.set_output(lips);
    assert_eq!(needs(film), consent);

    // And their video with a line that was. Its own sound isn't sent.
    let shot = film.create_shot("The user's own");
    film.turn_to(shot);
    let file = bundles.join("harbour.webm");
    write_video(&file, "A harbour", &vec![-0.25; RATE as usize / 2]);
    let content = BlobHash::of(&std::fs::read(&file).unwrap());
    let theirs = source(film, &file);
    let [_, speech] = spoken(film, "We go");
    let lips = synced(film, (theirs, "media"), (speech, "audio"));
    film.set_output(lips);
    film.set_output(speech);
    assert_eq!(needs(film), consent);
    let outputs = take(film, consent);

    let (given, _) = film
        .assets()
        .into_iter()
        .find(|(_, blob)| *blob == content)
        .unwrap();
    let (result, blob_of) = made(film, &outputs, lips);
    let (given, result) = (video_spec(&given), video_spec(&result));
    assert_eq!(
        (result.width, result.height, result.frames, result.duration),
        (given.width, given.height, given.frames, given.duration)
    );
    let bundle = bundles.join("Lighthouse.studio");
    let (_, line) = made(film, &outputs, speech);
    let line = read(&blob(&bundle, &line.to_hex()), SoundLayout::Mono);
    let sent = BlobHash::of(&in_16_bits(&filled_up(line, given.duration)));
    let (_, frames) = decode(&blob(&bundle, &blob_of.to_hex()), PixelFormat::Nv12);
    let stamp = Some(InputStamp::synced(&content, &sent));
    assert_eq!(read_input_stamp(&frames[0]), stamp);
}

#[test]
fn the_user_agrees_to_send_the_video_and_the_sound_in_process() {
    in_process(the_user_agrees_to_send_the_video_and_the_sound);
}

fn lengths_are_held_to_what_the_endpoint_takes(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut film(studio, bundles);
    let [_, speech] = spoken(film, "We go");
    let video = filmed(film, 11);
    let lips = synced(film, (video, "video"), (speech, "audio"));
    film.set_output(lips);
    film.pin(lips, LIP_SYNC_ENDPOINT);
    let set_length = |film: &mut Film<'_>, length| {
        film.set_param(video, "duration", Some(ParamValue::Rational(length)));
    };
    let half = tenths(5);
    let whole = Rational::whole;
    let given = whole(9);
    for (length, unmet) in [
        (
            whole(11),
            LimitUnmet::Duration {
                asked: whole(11),
                longest: whole(LONGEST_LIP_SYNC),
            },
        ),
        (
            given,
            LimitUnmet::SoundTooLong {
                given,
                longest: whole(LONGEST_DRIVING_SOUND),
            },
        ),
        (
            half,
            LimitUnmet::SoundTooShort {
                given: half,
                shortest: whole(SHORTEST_DRIVING_SOUND),
            },
        ),
    ] {
        set_length(film, length);
        let endpoint = EndpointId(LIP_SYNC_ENDPOINT.to_owned());
        let node = lips;
        let refused = CompileError::LimitUnmet {
            node,
            endpoint,
            unmet,
        };
        assert_eq!(refusals(film), [refused]);
    }

    // How long what comes out of another Node is isn't known before.
    let shot = film.create_shot("Drawn");
    film.turn_to(shot);
    let [_, speech] = spoken(film, "We go");
    let duration = ParamValue::Rational(half);
    let of = ("text_to_video", "prompt");
    let [_, video] = told(film, "Mara at the door", of, [("duration", duration)]);
    let edges = film.add("edges", []);
    film.connect((video, "video"), (edges, "media"));
    let lips = synced(film, (edges, "edges"), (speech, "audio"));
    film.set_output(lips);
    assert_eq!(cost(&compiled(film, lips)), "at least $0.00");
    let open = needs(film);
    film.start(agreeing_to(open)).unwrap();
    let outcome = format!("{:?}", film.finish().0);
    let why = "it takes at least 1 s of sound, not 1/2 s";
    assert!(outcome.contains(why), "{outcome}");
    let ran = Vec::from_iter(film.jobs().iter().filter_map(|job| job.node));
    assert!(!ran.contains(&lips), "{ran:?}");
}

#[test]
fn lengths_are_held_to_what_the_endpoint_takes_in_process() {
    in_process(lengths_are_held_to_what_the_endpoint_takes);
}
