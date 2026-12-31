//! Ticket #253: sound in the Preview Viewport. Everything is done through the
//! headless UI, and what comes of it is heard on a manual device, which takes
//! the samples when a test says so. No sample of the media is like another, so
//! what was heard says where playback was.

mod common;

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::TestRoot;
use common::shot::{until_finished, yielded};
use common::sounds::{fixture, write};
use common::ui::{MemoryStorage, UiHarness};
use egui::{Key, Modifiers, Pos2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    AssetId, ClipSource, ListeningVolume, ParamValue, PlaybackStopReason, ProjectId, Rational,
    SoundLayout, TrackKind,
};
use studio_media::ManualDevice;

const PATIENCE: Duration = Duration::from_secs(30);
const RATE: usize = 48_000;
/// The sound's length: two seconds.
const SAMPLES: usize = 2 * RATE;

/// The `index`th sample of `speech.wav`.
fn sample(index: usize) -> f32 {
    // Each is exact, and none is silent.
    (index + 1) as f32 / 131_072.0
}

/// Writes `speech.wav`, and imports it.
fn speech(root: &TestRoot, project: ProjectId) -> AssetId {
    let file = root.bundles().join("speech.wav");
    write(
        &file,
        SoundLayout::Mono,
        &Vec::from_iter((0..SAMPLES).map(sample)),
    );
    root.import(project, file)
}

struct Bench<'a> {
    ui: UiHarness<'a>,
    device: ManualDevice,
    events: Receiver<Event>,
}

impl<'a> Bench<'a> {
    /// A project that `setup` built, open in the workspace of a user whose UI
    /// state is `storage`.
    fn open<T>(
        storage: Option<&'a MemoryStorage>,
        setup: impl FnOnce(&TestRoot, ProjectId) -> T,
    ) -> Bench<'a> {
        let device = ManualDevice::new();
        let mut ui = UiHarness::restored_in(TestRoot::heard_on(&device), storage);
        let (project, bundle, _) = ui.root.create("Pilot", "");
        setup(&ui.root, project);
        ui.root.apply_session(Command::CloseProject { project });
        ui.dialogs.answer(&bundle);
        ui.menu("File", "Open Project…");
        let events = ui.root.engine.subscribe();
        Bench { ui, device, events }
    }

    /// Plays the next `count` samples, and gives back those of the left
    /// channel.
    fn hear(&mut self, count: usize) -> Vec<f32> {
        self.device.play(count);
        let heard = self.device.take_played();
        self.ui.harness.run_ok();
        heard.iter().copied().step_by(2).collect()
    }

    /// Hears a hundred samples, and checks that they start at `from`.
    fn assert_plays_from(&mut self, from: usize) {
        let heard = self.hear(100);
        let expected = Vec::from_iter((from..from + 100).map(sample));
        assert_eq!(heard, expected, "from {from}");
    }

    /// The next position the engine tells of.
    fn position(&self) -> Rational {
        loop {
            let event = self.events.recv_timeout(PATIENCE).unwrap();
            if let Event::PlaybackPosition { pts, .. } = event {
                return pts;
            }
        }
    }

    /// Where the waveform shows `time`, in seconds.
    fn at(&self, time: f32) -> Pos2 {
        let area = self.ui.rect("Waveform of “speech.wav”");
        let x = area.left() + area.width() * time / (SAMPLES / RATE) as f32;
        pos2(x, area.center().y)
    }

    /// Waits for the waveform, which is the only thing that paints this many
    /// bars.
    fn wait_waveform(&mut self) {
        self.ui
            .wait_until("the waveform", |ui| !waveforms(ui).is_empty());
        assert!(!self.ui.mentions("Making the waveform"));
    }
}

/// The areas of the waveforms painted.
fn waveforms(ui: &UiHarness) -> Vec<egui::Rect> {
    let shapes = ui.harness.output().shapes.iter();
    let meshes = shapes.filter_map(|clipped| match &clipped.shape {
        egui::Shape::Mesh(mesh) if mesh.vertices.len() >= 4 * 64 => Some(mesh.calc_bounds()),
        _ => None,
    });
    meshes.collect()
}

#[test]
fn an_audio_asset_plays_as_a_waveform_and_is_paused_looped_and_sought() {
    let mut bench = Bench::open(None, speech);
    let before = bench.ui.engine_project().1;

    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);
    bench.wait_waveform();
    let area = bench.ui.rect("Waveform of “speech.wav”");
    let shown = waveforms(&bench.ui)[0];
    // It gets louder all the time, up to three quarters of full scale.
    assert!((shown.width() - area.width()).abs() < 1.0);
    assert!(shown.height() < area.height() * 0.6);

    while bench.events.try_recv().is_ok() {}
    bench.ui.click_at(bench.at(1.5));
    bench.assert_plays_from(72_000);
    // It is told four times a second.
    bench.hear(RATE * 3 / 10);
    let told = bench.position();
    let sought = Rational::new(3, 2).unwrap();
    assert!(told >= sought && told < Rational::whole(2), "{told}");

    bench.ui.click("Pause");
    assert_eq!(bench.device.ask(100), 0);
    bench.ui.click_at(bench.at(1.75));
    assert_eq!(bench.device.ask(100), 0, "it stays paused");
    assert!(bench.ui.has("00:00:01:18"));
    assert!(bench.ui.has("of 00:00:02:00"));

    bench.ui.click("Loop");
    bench.ui.click("Play");
    bench.assert_plays_from(84_000);
    bench.hear(SAMPLES - 84_100);
    bench.assert_plays_from(0);

    // And no longer.
    bench.ui.click("Loop");
    bench.hear(SAMPLES - 100);
    loop {
        match bench.events.recv_timeout(PATIENCE).unwrap() {
            Event::PlaybackStopped { reason, .. } => {
                assert_eq!(reason, PlaybackStopReason::Ended);
                break;
            }
            Event::PlaybackPosition { pts, .. } => assert!(pts < Rational::whole(2)),
            _ => {}
        }
    }
    bench.ui.wait_until("the end", |ui| ui.has("Play"));
    assert_eq!(waveforms(&bench.ui).len(), 1, "it is still there");
    bench.ui.click("Play");
    bench.assert_plays_from(0);

    assert_eq!(bench.ui.engine_project().1, before);
}

#[test]
fn dragging_over_the_waveform_is_silent_and_stays_where_it_ends() {
    let mut bench = Bench::open(None, speech);
    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);

    let (from, to) = (bench.at(0.25), bench.at(1.25));
    bench.ui.drag_between(from, to);

    assert_eq!(bench.device.ask(100), 0);
    bench.ui.click("Play");
    bench.assert_plays_from(60_000);
}

/// The Timeline had the focus all along, and gets the viewport back.
#[test]
fn turning_to_the_timeline_ends_what_was_played_instead() {
    let mut bench = Bench::open(None, |root, project| {
        speech(root, project);
        let kind = TrackKind::Video;
        let added = root.send(Command::AddTrack { project, kind });
        let Ok(Reply::TrackAdded { track, .. }) = added else {
            panic!("expected TrackAdded, got {added:?}");
        };
        let picture = root.import(project, fixture("quadrants.png"));
        let clip = Command::PlaceClip {
            project,
            track,
            source: ClipSource::Asset { asset: picture },
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: Rational::whole(4),
            with_sound: false,
        };
        root.send(clip).unwrap();
    });
    bench.ui.click("Edit");
    let ruler = bench.ui.rect("Timeline ruler");
    let two_seconds = pos2(ruler.left() + 2.0 * 96.0, ruler.center().y);
    bench.ui.click_at(two_seconds);
    bench.ui.click("Assets");
    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);
    assert!(bench.ui.has("Waveform of “speech.wav”"));

    let ruler = bench.ui.rect("Timeline ruler");
    bench
        .ui
        .click_at(pos2(ruler.left() + 96.0, ruler.center().y));

    assert!(!bench.ui.has("Waveform of “speech.wav”"));
    let is_timeline = |ui: &mut UiHarness| ui.has("of 00:00:04:00");
    bench.ui.wait_until("the Timeline", is_timeline);
    assert_eq!(bench.device.ask(100), 0);
    assert!(bench.position() >= Rational::whole(1));
}

#[test]
fn the_waveform_asks_for_a_place_once_even_at_its_end() {
    let mut bench = Bench::open(None, speech);
    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);
    let (from, to) = (bench.at(1.0), bench.at(1.9999));
    bench.ui.harness.drag_at(from);
    bench.ui.harness.hover_at(to);
    bench.ui.settle();
    while bench.events.try_recv().is_ok() {}

    for _ in 0..10 {
        bench.ui.settle();
    }

    let again = bench.events.try_iter();
    let again = Vec::from_iter(again.filter(|e| matches!(e, Event::PlaybackPosition { .. })));
    assert_eq!(again, []);
}

#[test]
fn a_take_is_heard_from_the_takes_list() {
    let mut bench = Bench::open(None, |root, project| {
        let shot = root.create_shot(project, None, "Narrated").unwrap();
        let asset = ParamValue::Asset(speech(root, project));
        let source = root.add_node(project, shot, "asset_source", [("asset", asset)]);
        root.set_output(project, shot, source);
        let tone = ParamValue::Asset(root.import(project, fixture("tone.wav")));
        let run = || {
            let events = root.engine.subscribe();
            let run = root.run(project, shot, None).unwrap();
            yielded(&until_finished(&events, run));
        };
        run();
        let other = Command::SetParam {
            project,
            owner: shot.into(),
            node: source,
            name: "asset".to_owned(),
            value: Some(tone),
        };
        root.apply(other).unwrap();
        run();
    });

    // The Shot's selected Take, the last one, starts by itself.
    bench.ui.click("Narrated");
    bench.hear(100);

    let (_, snapshot) = bench.ui.engine_project();
    let shot = snapshot.project.storyboard.shots().next().unwrap();
    let [first, second] = shot.takes.as_slice() else {
        panic!("expected two Takes");
    };
    for _ in 0..2 {
        bench.ui.click(&format!("Play Take {}", first.id));
        let shown = format!("Waveform of Take {} of “Narrated”", first.id);
        assert!(bench.ui.has(&shown));
        bench.assert_plays_from(0);
    }
    bench.ui.click(&format!("Play Take {}", second.id));
    let shown = format!("Waveform of Take {} of “Narrated”", second.id);
    assert!(bench.ui.has(&shown));
}

/// Turns the volume to `percent`.
fn turn_to(ui: &mut UiHarness, percent: f32) {
    let slider = ui.rect("Listening volume");
    // The knob stays within the slider.
    let radius = slider.height() / 2.5;
    let way = slider.shrink2(egui::vec2(radius, 0.0));
    let x = way.left() + way.width() * percent / 100.0;
    ui.drag_between(way.right_center(), pos2(x, way.center().y));
}

#[test]
fn the_volume_is_kept_for_the_user_and_not_in_the_project() {
    let mut bench = Bench::open(None, speech);
    let before = bench.ui.engine_project().1;
    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);

    turn_to(&mut bench.ui, 50.0);
    let slider = bench.ui.harness.get_by_label("Listening volume");
    let volume = slider.accesskit_node().numeric_value().unwrap() as u8;
    assert!((45..=55).contains(&volume), "{volume}");
    let gain = ListeningVolume::new(volume).unwrap().gain();
    assert_eq!(bench.hear(1), [sample(100) * gain]);

    bench.ui.click("Mute");
    assert_eq!(bench.hear(10), [0.0; 10]);
    assert!(bench.ui.has("Nothing is heard: it is muted."));
    bench.ui.click("Mute");
    assert_eq!(bench.hear(1), [sample(111) * gain]);
    assert_eq!(bench.ui.engine_project().1, before);

    // Another project on another day.
    let storage = bench.ui.save();
    drop(bench);
    let mut bench = Bench::open(Some(&storage), speech);
    bench.ui.click("Play speech.wav");
    assert_eq!(bench.hear(1), [sample(0) * gain]);
}

#[test]
fn the_volume_stays_clear_of_the_time_in_every_preset() {
    let mut bench = Bench::open(None, speech);
    let ui = &mut bench.ui;
    ui.click("Play speech.wav");

    for preset in ["Story", "Shot", "Edit"] {
        ui.click(preset);
        let length = ui.rect("of 00:00:02:00");
        for beside in ["Mute", "Listening volume"] {
            let beside = ui.rect(beside);
            assert!(!beside.intersects(length), "{preset}: {beside} on {length}");
        }
    }
}

#[test]
fn it_says_in_words_that_nothing_is_heard_and_plays_on() {
    let mut bench = Bench::open(None, speech);
    bench.device.unplug();

    bench.ui.click("Play speech.wav");

    bench.ui.wait_until("the reason", |ui| {
        ui.has("Nothing is heard: there is no sound output.")
    });
    // By the system's clock, two seconds later.
    bench.ui.wait_until("the end", |ui| ui.has("Play"));
    assert!(bench.ui.mentions("Nothing is heard"), "it still says so");

    bench.device.plug_in();
    bench.ui.click("Play");
    bench.assert_plays_from(0);
    assert!(!bench.ui.mentions("Nothing is heard"));
}

#[test]
fn the_transport_is_reached_and_used_by_keyboard() {
    let mut bench = Bench::open(None, speech);
    bench.ui.click("Play speech.wav");
    bench.assert_plays_from(0);

    // The panel's own keys, while nothing has the focus.
    bench.ui.harness.key_press(Key::Home);
    bench.ui.settle();
    bench.assert_plays_from(0);
    bench.ui.harness.key_press(Key::Space);
    bench.ui.settle();
    assert_eq!(bench.device.ask(100), 0);
    assert!(bench.ui.has("Play"));

    let mut reached = Vec::new();
    for _ in 0..200 {
        bench
            .ui
            .harness
            .key_press_modifiers(Modifiers::NONE, Key::Tab);
        bench.ui.settle();
        reached.extend(bench.ui.focused().map(|(name, _)| name));
        if reached.last().is_some_and(|name| name == "Loop") {
            break;
        }
    }
    assert!(reached.iter().any(|name| name == "Play"), "{reached:?}");
    bench.ui.harness.key_press(Key::Space);
    bench.ui.settle();
    let is_down = |ui: &UiHarness, label| {
        let node = ui.harness.get_by_label(label);
        node.accesskit_node().toggled()
    };
    assert_eq!(
        is_down(&bench.ui, "Loop"),
        Some(egui::accesskit::Toggled::True)
    );

    for (label, key) in [("Mute", Key::Enter), ("Listening volume", Key::ArrowLeft)] {
        bench.ui.harness.get_by_label(label).focus();
        bench.ui.harness.key_press(key);
        bench.ui.settle();
    }
    let slider = bench.ui.harness.get_by_label("Listening volume");
    assert_eq!(slider.accesskit_node().numeric_value(), Some(99.0));
    // Whoever turns the volume wants to hear it.
    assert_eq!(
        is_down(&bench.ui, "Mute"),
        Some(egui::accesskit::Toggled::False)
    );
}

#[test]
fn a_sound_that_cannot_be_read_says_so_instead_of_a_waveform() {
    let mut bench = Bench::open(None, |root, project| {
        speech(root, project);
    });
    let (_, snapshot) = bench.ui.engine_project();
    let asset = snapshot.project.assets[0].clone();
    let bundle = bench.ui.root.bundles().join("Pilot.studio");
    let blob = common::blob(Path::new(&bundle), &asset.blob.to_hex());
    std::fs::write(blob, b"no sound").unwrap();

    bench.ui.click("Play speech.wav");

    bench
        .ui
        .wait_until("the reason", |ui| ui.mentions("can't be read"));
    assert!(!bench.ui.mentions("Making the waveform"));
}
