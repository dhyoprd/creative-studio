//! What a person needs to judge M4 by eye (ticket #213): whether cameras go
//! the way they are told on fal, and whether the drift verdicts are right.
//!
//! ```text
//! cargo run -p studio-app --example m4_live_checks -- camera <new folder>
//! FAL_KEY=... cargo run -p studio-app --example m4_live_checks -- camera <new folder> --pay
//! ```
//!
//! The first says what it would make and what that costs, and makes nothing.
//! The second makes one clip for each Camera Move that an Endpoint of each
//! camera form takes. They become the Takes of a project in the folder, one
//! Shot for each, to watch in the app beside the Set Viewport's Lens.
//!
//! ```text
//! cargo run -p studio-app --example m4_live_checks -- faces <folder of photos> <video>...
//! ```
//!
//! That says how alike the faces in each video are to the person in the
//! photos, in numbers. It runs on this machine only and keeps nothing but the
//! face Models, 39 MB, in `live-checks/models` under the current folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use studio_app::AppConfig;
use studio_core::api::{Command, Event, Reply, Request, RunOutcome};
use studio_core::{
    AnalysisOutcome, AssetId, CameraLoss, CameraMove, CharacterReference, ColorMeta, ColorRange,
    CompileWarning, ControlKind, DagNode, Drift, DriftSource, EditRate, EndpointId, Engine, Error,
    Findings, Format, Frame, MediaWriter, Millionths, MoveDirection, NodeId, NodeTypeId,
    ParamValue, PixelFormat, PortRef, ProjectId, ProviderId, ProviderKey, Rational, Resolution,
    ResolutionChoice, RunAcceptance, RunId, Share, ShotId, Strength, Usd, VideoCodec,
    VideoEncoding, YuvMatrix,
};
use studio_media::Writer;

type Result<T> = std::result::Result<T, String>;

const USAGE: &str = "usage: m4_live_checks camera <new folder> [--pay]\n       \
                     m4_live_checks faces <folder of photos> <video>...";

/// The picture the clips start from, under this crate's folder.
const PICTURE: &str = "tests/fixtures/lighthouse.png";
const PROMPT: &str = "A lighthouse on a rock, in calm weather";
/// How closely the clip that needs a Control Map follows it: hardly, as a map
/// of a scene that stands still holds the camera back.
const LOOSELY: f64 = 0.2;
/// How long nothing may happen while clips are made.
const PATIENCE: Duration = Duration::from_secs(1_200);

/// A way in which Endpoints take a camera, and the cheapest that takes it so.
struct Form {
    name: &'static str,
    endpoint: &'static str,
    resolution: u32,
    /// How long the clip is, in 24ths of a second.
    frames: i64,
    /// How long the camera moves, in seconds.
    moves: i64,
    /// Whether the Endpoint makes nothing without a Control Map.
    steered: bool,
}

const FORMS: [Form; 3] = [
    Form {
        name: "path",
        endpoint: "minimax/h3-max/camera-controls",
        resolution: 480,
        frames: 90,
        moves: 3,
        steered: false,
    },
    Form {
        name: "named",
        endpoint: "fal-ai/ltx-2.3-22b/distilled/reference-video-to-video",
        resolution: 480,
        frames: 73,
        moves: 3,
        steered: true,
    },
    Form {
        name: "words",
        endpoint: "fal-ai/veo3.1/lite/image-to-video",
        resolution: 720,
        frames: 96,
        moves: 3,
        steered: false,
    },
];

/// How far each Move goes: enough to see, in degrees, metres or times.
fn amount(direction: MoveDirection) -> f64 {
    use MoveDirection::*;
    match direction {
        PanLeft | PanRight => 20.0,
        TiltUp | TiltDown | RollClockwise | RollCounterclockwise => 15.0,
        DollyIn | DollyOut | TruckLeft | TruckRight => 1.0,
        PedestalUp | PedestalDown => 0.5,
        ZoomIn | ZoomOut => 1.5,
    }
}

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let done = match arguments.as_slice() {
        ["camera", folder] => clips(AppConfig::new, Path::new(folder), None, |_, _| true),
        ["camera", folder, "--pay"] => match std::env::var("FAL_KEY") {
            Ok(key) => clips(AppConfig::new, Path::new(folder), Some(&key), |_, _| true),
            Err(_) => Err("it needs FAL_KEY".to_owned()),
        },
        ["faces", photos, videos @ ..] if !videos.is_empty() => faces(Path::new(photos), videos),
        _ => Err(USAGE.to_owned()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// A project on an engine of its own.
struct Film {
    engine: Engine,
    events: Receiver<Event>,
    project: ProjectId,
}

impl Film {
    fn new(config: &AppConfig, folder: &Path, name: &str) -> Result<Film> {
        let engine = studio_app::compose(config).map_err(|error| error.to_string())?;
        let events = engine.subscribe();
        let created = engine.request(Request::new(Command::CreateProject {
            path: folder.to_owned(),
            name: name.to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).expect("a rate"),
            primary_format: Format::new(1920, 1080).expect("a size"),
        }));
        match created {
            Ok(Reply::Opened { project, .. }) => Ok(Film {
                engine,
                events,
                project,
            }),
            other => Err(format!("there is no new project: {other:?}")),
        }
    }

    fn send(&self, command: Command) -> Result<Reply> {
        let replied = self.engine.request(Request::new(command));
        replied.map_err(|error| error.to_string())
    }

    fn import(&self, file: &Path) -> Result<AssetId> {
        let (project, path) = (self.project, file.to_owned());
        match self.send(Command::ImportMedia { project, path })? {
            Reply::AssetImported { asset, .. } => Ok(asset),
            other => Err(format!("{} was not imported: {other:?}", file.display())),
        }
    }

    fn next_event(&self) -> Result<Event> {
        self.events
            .recv_timeout(PATIENCE)
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => "nothing happened for 20 minutes".to_owned(),
                RecvTimeoutError::Disconnected => "the engine has stopped".to_owned(),
            })
    }

    fn add<const N: usize>(
        &self,
        shot: ShotId,
        node_type: &str,
        params: [(&str, ParamValue); N],
    ) -> Result<NodeId> {
        let added = self.send(Command::AddNode {
            project: self.project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: params.map(|(name, value)| (name.to_owned(), value)).into(),
        })?;
        match added {
            Reply::NodeAdded { node, .. } => Ok(node),
            other => Err(format!("there is no new Node: {other:?}")),
        }
    }

    fn connect(&self, shot: ShotId, from: (NodeId, &str), to: (NodeId, &str)) -> Result<()> {
        let project = self.project;
        self.send(Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(from.0, from.1),
            to: PortRef::new(to.0, to.1),
        })?;
        Ok(())
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

/// A Shot whose clip is to be made, and what that costs.
struct Clip {
    shot: ShotId,
    name: String,
    cost: Usd,
}

/// Makes a clip of each of the `wanted` Moves in each form, if there is a key
/// to `pay` with. Otherwise it only says what they would cost, and leaves
/// nothing in the `folder`.
fn clips(
    config: impl FnOnce(PathBuf) -> AppConfig,
    folder: &Path,
    pay: Option<&str>,
    wanted: impl Fn(&Form, MoveDirection) -> bool,
) -> Result<String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let folder = match pay {
        Some(_) if folder.join("Camera Moves.studio").exists() => {
            return Err("the folder has such clips already; take another".to_owned());
        }
        Some(_) => folder,
        None => scratch.path(),
    };
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let film = Film::new(
        &config(folder.join("work").join("cache")),
        folder,
        "Camera Moves",
    )?;
    // Nothing is compiled for fal without a key. This one is nobody's.
    let nobodys = "00000000-0000-4000-8000-000000000000:00000000000000000000000000000000";
    film.send(Command::SetProviderKey {
        provider: ProviderId(studio_ml::FAL.to_owned()),
        key: ProviderKey::parse(pay.unwrap_or(nobodys)).map_err(|error| error.to_string())?,
    })?;
    let picture = film.import(&Path::new(env!("CARGO_MANIFEST_DIR")).join(PICTURE))?;
    let ground = scratch.path().join("ground.mkv");
    write_ground(&ground)?;
    let ground = film.import(&ground)?;

    let (mut said, mut all, mut total) = (String::new(), Vec::new(), 0);
    for form in &FORMS {
        let (mut names, mut cost) = (Vec::new(), 0);
        for direction in MoveDirection::ALL.into_iter().filter(|d| wanted(form, *d)) {
            let Some(clip) = direct(&film, form, direction, (picture, ground))? else {
                continue;
            };
            names.push(direction.to_string());
            cost += clip.cost.as_nanos();
            all.push(clip);
        }
        if names.is_empty() {
            continue;
        }
        let usd = Usd::from_nanos(cost);
        let (name, endpoint, names) = (form.name, form.endpoint, names.join(", "));
        said += &format!("{name}, on {endpoint}, for ${usd}: {names}\n");
        total += cost;
    }
    let total = Usd::from_nanos(total);
    said += &format!("clips: {}, for ${total} in all\n", all.len());
    if pay.is_none() {
        return Ok(said + "nothing was made; add --pay to make them");
    }
    println!("{said}");
    let failed = make(&film, &all)?;
    let project = folder.join("Camera Moves.studio");
    match failed {
        0 => Ok(format!("open {} in the app", project.display())),
        failed => Err(format!(
            "{failed} of them failed; the others are in {}",
            project.display()
        )),
    }
}

/// A Shot that makes `direction` on the Endpoint of `form`, from the picture
/// and, where one is needed, by the Control Map. `None` if the Endpoint has no
/// way to be told of this Move.
fn direct(
    film: &Film,
    form: &Form,
    direction: MoveDirection,
    (picture, ground): (AssetId, AssetId),
) -> Result<Option<Clip>> {
    let project = film.project;
    let name = format!("{}: {direction}", form.name);
    let created = film.send(Command::CreateShot {
        project,
        name: name.clone(),
        scene: None,
        index: None,
    })?;
    let Reply::ShotCreated { shot, .. } = created else {
        return Err(format!("there is no new Shot: {created:?}"));
    };
    let change = CameraMove {
        direction,
        amount: Millionths::new(amount(direction)).expect("an amount"),
        start: Rational::ZERO,
        end: Rational::whole(form.moves),
    };
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: vec![change],
    })?;
    let resolution = Resolution::new(form.resolution).expect("a resolution");
    let duration = Rational::new(form.frames, 24).expect("a length");
    let words = ParamValue::Text(PROMPT.to_owned());
    let prompt = film.add(shot, "prompt", [("text", words)])?;
    let first = film.add(
        shot,
        "asset_source",
        [("asset", ParamValue::Asset(picture))],
    )?;
    let set = film.add(shot, "set_source", [])?;
    let video = film.add(
        shot,
        "image_to_video",
        [
            ("duration", ParamValue::Rational(duration)),
            (
                "resolution",
                ParamValue::Resolution(ResolutionChoice::Named(resolution)),
            ),
        ],
    )?;
    film.connect(shot, (prompt, "text"), (video, "prompt"))?;
    film.connect(shot, (first, "media"), (video, "first_image"))?;
    film.connect(shot, (set, "camera"), (video, "camera"))?;
    if form.steered {
        let map = film.add(shot, "asset_source", [("asset", ParamValue::Asset(ground))])?;
        film.connect(shot, (map, "media"), (video, ControlKind::Depth.input()))?;
        film.send(Command::SetParam {
            project,
            owner: shot.into(),
            node: video,
            name: ControlKind::Depth.strength_param().to_owned(),
            value: Share::new(LOOSELY).map(|share| ParamValue::Strength(Strength::Share(share))),
        })?;
    }
    film.send(Command::SetOutputNode {
        project,
        owner: shot.into(),
        node: video,
        output: true,
    })?;
    film.send(Command::PinEndpoint {
        project,
        owner: shot.into(),
        node: video,
        endpoint: Some(EndpointId(form.endpoint.to_owned())),
    })?;
    let compiled = film.send(Command::Compile {
        project,
        owner: shot.into(),
    })?;
    let Reply::Compiled { dag, reuse } = compiled else {
        return Err(format!("{name} did not compile: {compiled:?}"));
    };
    let node = dag.nodes.iter().find(|node| node.id == video);
    if node.is_none_or(is_not_told) {
        film.send(Command::DeleteShot { project, shot })?;
        return Ok(None);
    }
    let cost = reuse.new_cost.usd;
    Ok(Some(Clip { shot, name, cost }))
}

/// Whether the Endpoint of `node` hears nothing of its camera's only Move.
fn is_not_told(node: &DagNode) -> bool {
    node.warnings.iter().any(|warning| {
        matches!(
            warning,
            CompileWarning::CameraLoss {
                loss: CameraLoss::LensChange | CameraLoss::UnnamedMove { .. }
            }
        )
    })
}

/// Makes all of `clips` at once, as far as fal lets that, and returns how many
/// failed. Each may cost what was said, and no more.
fn make(film: &Film, clips: &[Clip]) -> Result<usize> {
    let mut failed = 0;
    let mut running: BTreeMap<RunId, &Clip> = BTreeMap::new();
    for clip in clips {
        let run = |acceptance| {
            film.engine.request(Request::new(Command::Run {
                project: film.project,
                owner: clip.shot.into(),
                targets: None,
                acceptance,
            }))
        };
        let started = match run(None) {
            Err(Error::AcceptanceRequired { needs, .. }) => run(Some(RunAcceptance {
                max_cost_usd: Some(clip.cost),
                items: needs,
            })),
            started => started,
        };
        match started {
            Ok(Reply::RunStarted { run }) => {
                running.insert(run, clip);
            }
            other => {
                eprintln!("{}: it did not start: {other:?}", clip.name);
                failed += 1;
            }
        }
    }
    while !running.is_empty() {
        let Event::RunFinished { run, outcome, .. } = film.next_event()? else {
            continue;
        };
        let Some(clip) = running.remove(&run) else {
            continue;
        };
        match outcome {
            RunOutcome::Succeeded => println!("{}: made", clip.name),
            other => {
                eprintln!("{}: {other:?}", clip.name);
                failed += 1;
            }
        }
    }
    Ok(failed)
}

/// The depth of a bare ground under an empty sky, which stands still for as
/// long as the clips that need a Control Map.
fn write_ground(file: &Path) -> Result<()> {
    let (width, height) = (864, 480);
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Full,
    };
    let row = |row: u32| {
        let below = row.saturating_sub(height / 2);
        let near = (255 * below / (height / 2)) as u8;
        std::iter::repeat_n(near, 3 * width as usize)
    };
    let data: Vec<u8> = (0..height).flat_map(row).collect();
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width,
        height,
        frame_rate: Rational::whole(24),
        format: PixelFormat::Rgb8,
        color,
    };
    let said = |error: studio_core::MediaError| error.to_string();
    let mut sink = Writer::new().create(file, &encoding).map_err(said)?;
    let steered = FORMS.iter().filter(|form| form.steered);
    let frames = steered.map(|form| form.frames).max().unwrap_or(0);
    for n in 0..frames {
        let frame = Frame {
            pts: Rational::new(n, 24).expect("a time"),
            width,
            height,
            format: PixelFormat::Rgb8,
            color,
            data: data.clone(),
        };
        sink.write_frame(&frame).map_err(said)?;
    }
    sink.finish().map_err(said)?;
    Ok(())
}

/// Says how alike the faces in each of `videos` are to the one in the
/// `photos`.
fn faces(photos: &Path, videos: &[&str]) -> Result<String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut config = AppConfig::new(scratch.path().join("cache"));
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    config.models.dir = here.join("live-checks").join("models");
    likenesses(&config, scratch.path(), photos, videos)
}

fn likenesses(config: &AppConfig, folder: &Path, photos: &Path, videos: &[&str]) -> Result<String> {
    let film = Film::new(config, folder, "Faces")?;
    let project = film.project;
    let entries = std::fs::read_dir(photos).map_err(|error| error.to_string())?;
    let files = entries.map(|entry| entry.map(|entry| entry.path()));
    let mut files: Vec<_> = files
        .collect::<std::io::Result<_>>()
        .map_err(|error| error.to_string())?;
    files.sort();
    let references: Vec<_> = files
        .iter()
        .map(|file| {
            let asset = film.import(file)?;
            Ok(CharacterReference { asset, crop: None })
        })
        .collect::<Result<_>>()?;
    let name = "whoever is in the photos".to_owned();
    let created = film.send(Command::CreateCharacter { project, name })?;
    let Reply::CharacterCreated { character, .. } = created else {
        return Err(format!("there is no new Character: {created:?}"));
    };
    film.send(Command::SetCharacterReferences {
        project,
        character,
        references,
    })?;

    let mut said = Vec::new();
    for video in videos {
        let asset = film.import(Path::new(video))?;
        let score = |acceptance| {
            film.engine.request(Request::new(Command::ScoreDrift {
                project,
                source: DriftSource::Asset { asset },
                characters: vec![character],
                acceptance,
            }))
        };
        // On this machine nothing is asked but to download the face Models.
        let started = match score(None) {
            Err(Error::AcceptanceRequired { needs, .. }) => score(Some(RunAcceptance {
                max_cost_usd: None,
                items: needs,
            })),
            started => started,
        };
        let analysis = match started {
            Ok(Reply::AnalysisStarted { analysis }) => analysis,
            other => return Err(format!("{video} can't be scored: {other:?}")),
        };
        let outcome = loop {
            match film.next_event()? {
                Event::AnalysisFinished {
                    analysis: of,
                    outcome,
                    ..
                } if of == analysis => break outcome,
                _ => {}
            }
        };
        let AnalysisOutcome::Succeeded {
            findings: Findings::Drift { characters, .. },
        } = outcome
        else {
            return Err(format!("{video} was not scored: {outcome:?}"));
        };
        let found = characters.iter().map(|found| in_numbers(&found.drift));
        said.extend(found.map(|found| format!("{video}: {found}")));
    }
    Ok(said.join("\n"))
}

fn in_numbers(drift: &Drift) -> String {
    match drift {
        Drift::Scored {
            verdict,
            frames,
            seen_in,
            likeness,
        } => {
            let alike = likeness.map_or(String::new(), |likeness| {
                format!(
                    ", median {:.3}, lowest {:.3} at {} s",
                    likeness.median.cosine(),
                    likeness.lowest.cosine(),
                    likeness.lowest_at
                )
            });
            format!("{verdict:?}{alike}, seen in {seen_in} of {frames} Frames")
        }
        Drift::NotScorable { why } => format!("not scorable: {why:?}"),
    }
}

#[cfg(test)]
mod tests {
    use studio_ml::loopback::{Body, Loopback, Recording};
    use studio_ml::test_provider::MadeUpFace;

    use super::*;

    const KEY: &str = "3f2b8c1d-9e4a-4b7c-8d6e-5f0a1b2c3d4e:0f1e2d3c4b5a69788796a5b4c3d2e1f0";

    fn asking(vendor: &Loopback) -> impl FnOnce(PathBuf) -> AppConfig {
        let port = vendor.port();
        move |cache| {
            let mut config = AppConfig::new(cache);
            config.providers.loopback_port = Some(port);
            config
        }
    }

    #[test]
    fn without_a_yes_it_only_says_what_every_move_in_every_form_costs() {
        let folder = tempfile::tempdir().unwrap();
        let vendor = Loopback::replay([]);

        let said = clips(asking(&vendor), folder.path(), None, |_, _| true).unwrap();

        assert_eq!(
            said,
            "path, on minimax/h3-max/camera-controls, for $2.25: pan left, pan right, tilt up, \
             tilt down, clockwise roll, counterclockwise roll, dolly in, dolly out, truck left, \
             truck right, pedestal up, pedestal down\n\
             named, on fal-ai/ltx-2.3-22b/distilled/reference-video-to-video, for $0.21609834: \
             dolly in, dolly out, truck left, truck right, pedestal up, pedestal down\n\
             words, on fal-ai/veo3.1/lite/image-to-video, for $1.68: pan left, pan right, tilt \
             up, tilt down, clockwise roll, counterclockwise roll, dolly in, dolly out, truck \
             left, truck right, pedestal up, pedestal down, zoom in, zoom out\n\
             clips: 32, for $4.14609834 in all\n\
             nothing was made; add --pay to make them"
        );
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        let mut requests = vendor.requests().into_iter();
        assert!(!requests.any(|request| request.url.as_str().contains("queue.fal.run")));
    }

    #[test]
    fn a_clip_that_is_paid_for_is_a_take_of_the_project() {
        let folder = tempfile::tempdir().unwrap();
        let mut made = Recording::load("fal/picture_animated");
        let submissions = made.exchanges.iter_mut();
        for exchange in submissions.filter(|e| e.request.url.contains("queue.fal.run")) {
            if exchange.request.body.is_some() {
                exchange.request.body = Some(Body::Encoded("whatever it is".to_owned()));
            }
        }
        let vendor = Loopback::replay([made]);
        let one =
            |form: &Form, direction| form.name == "words" && direction == MoveDirection::DollyIn;

        let said = clips(asking(&vendor), folder.path(), Some(KEY), one).unwrap();

        assert!(said.contains("Camera Moves.studio"), "{said}");
        assert!(folder.path().join("Camera Moves.studio").is_dir());
        let again = clips(asking(&vendor), folder.path(), Some(KEY), one);
        assert!(again.unwrap_err().contains("already"));
    }

    /// A photo, or a video of a second, of a made-up face.
    fn write(file: &Path, person: u8, frames: i64) {
        let (width, height) = (160, 120);
        let color = ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        };
        let mut picture = Frame {
            pts: Rational::ZERO,
            width,
            height,
            format: PixelFormat::Rgb8,
            color,
            data: vec![90; 3 * 160 * 120],
        };
        MadeUpFace::new(person, (40, 30), 60).draw(&mut picture);
        if frames == 0 {
            Writer::new().write_still(file, &picture).unwrap();
            return;
        }
        let encoding = VideoEncoding {
            codec: VideoCodec::Ffv1,
            width,
            height,
            frame_rate: Rational::whole(24),
            format: PixelFormat::Rgb8,
            color,
        };
        let mut sink = Writer::new().create(file, &encoding).unwrap();
        for n in 0..frames {
            picture.pts = Rational::new(n, 24).unwrap();
            sink.write_frame(&picture).unwrap();
        }
        sink.finish().unwrap();
    }

    #[test]
    fn faces_are_compared_in_numbers() {
        let folder = tempfile::tempdir().unwrap();
        let photos = folder.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        write(&photos.join("one.png"), 41, 0);
        let videos = [("same.mkv", 41), ("other.mkv", 97)].map(|(name, person)| {
            let file = folder.path().join(name);
            write(&file, person, 24);
            file.to_str().unwrap().to_owned()
        });
        let mut config = AppConfig::new(folder.path().join("cache"));
        config.providers.test_provider.faces = true;

        let videos = videos.each_ref().map(String::as_str);
        let said = likenesses(&config, folder.path(), &photos, &videos).unwrap();

        let lines: Vec<_> = said.lines().collect();
        let [same, other] = lines[..] else {
            panic!("expected two lines, got {said}");
        };
        let alike = "same.mkv: Holds, median 1.000, lowest 1.000 at 0/1 s, seen in 2 of 2 Frames";
        assert!(same.ends_with(alike), "{same}");
        assert!(other.contains("other.mkv: "), "{other}");
        assert!(!other.contains("Holds"), "{other}");
    }
}
