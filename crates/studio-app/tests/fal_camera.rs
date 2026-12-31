//! Ticket #210: a virtual camera steers fal's videos, by its path where an
//! Endpoint follows one, and in words everywhere else.

mod common;

use common::TestRoot;
use common::fal::{CAMERA_ENDPOINT, PROMPT, animation, fal, picture, pictures, showing, uploads};
use common::film::Film;
use common::jobs::Workspace;
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use serde::Deserialize;
use serde_json::Value;
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    Camera, CameraForm, CameraKey, CameraLoss, CameraMove, CameraPath, Capability, CompileWarning,
    DagNode, JobRequest, Millionths, MoveDirection, NodeId, ParamValue, Provider, Rational,
    Resolution,
};
use studio_ml::loopback::{Fault, Loopback};

/// What fal is sent for `request` to its Endpoint `id`, which turns it away:
/// nobody recorded an answer.
async fn sent_for(
    provider: &dyn Provider,
    vendor: &Loopback,
    id: &str,
    request: &JobRequest,
) -> Value {
    let files = [picture()];
    let dir = tempfile::tempdir().unwrap();
    let ana = pictures(dir.path(), 2);
    let files: Vec<_> = files
        .iter()
        .chain(&ana)
        .map(|file| file.as_path())
        .collect();
    let workspace = Workspace::with_inputs(&files);
    let endpoint = common::local::endpoint(provider, id);
    vendor.script(&format!("queue.fal.run/{id}"), [Fault::status(422, [])]);

    let refused = provider.submit(&endpoint, request, &workspace.workspace);

    assert!(refused.await.is_err());
    let last = vendor.requests().pop().unwrap();
    assert!(last.url.as_str().ends_with(id), "{id}: {last:?}");
    serde_json::from_slice(&last.body).unwrap()
}

/// A server that takes [`picture`] and two more.
fn vendor() -> Loopback {
    let dir = tempfile::tempdir().unwrap();
    let mut files = pictures(dir.path(), 2);
    files.insert(0, picture());
    Loopback::replay([uploads(&common::fal::read_all(&files)).0])
}

/// The golden table of the virtual camera, as `studio-core`'s own test reads
/// it.
#[derive(Deserialize)]
struct Table {
    paths: Vec<Golden>,
}

#[derive(Deserialize)]
struct Golden {
    what: String,
    keys: Vec<CameraKey>,
    /// Moments of the path, each with the camera there.
    samples: Vec<CameraKey>,
}

/// `camera` as a matrix to the world, by the textbook's formula for a
/// quaternion and none of the engine's.
fn to_the_world(camera: &Camera) -> [[f64; 4]; 4] {
    let [x, y, z, w] = camera.rotation.map(Millionths::value);
    let [px, py, pz] = camera.position.map(Millionths::value);
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
            px,
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
            py,
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
            pz,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn times(a: [[f64; 4]; 4], b: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
    a.map(|row| [0, 1, 2, 3].map(|column| (0..4).map(|i| row[i] * b[i][column]).sum()))
}

/// An animation of [`picture`] that this Endpoint makes: fourteen seconds and
/// a little, which every golden path but its odd far moment fits in.
fn directed(path: CameraPath) -> JobRequest {
    let mut request = animation(&picture(), PROMPT, 0);
    if let JobRequest::ImageToVideo {
        duration,
        resolution,
        camera,
        ..
    } = &mut request
    {
        *duration = Rational::new(345, 24).unwrap();
        *resolution = Resolution::new(768);
        *camera = Some(path);
    }
    request
}

/// Each pose fal gets takes the first camera of the golden table's path to
/// the one it has at the time of that Frame, whatever its place in the world.
#[tokio::test]
async fn the_path_arrives_as_the_golden_table_has_it() {
    let table = include_str!("../../studio-core/tests/fixtures/camera.json");
    let table: Table = serde_json::from_str(table).unwrap();
    let mut compared = 0;
    for Golden {
        what,
        keys,
        samples,
    } in table.paths
    {
        let path = CameraPath::new(keys).unwrap();
        let first = path.keys()[0];
        let vendor = vendor();
        let provider = fal(vendor.port());

        let input = sent_for(&*provider, &vendor, CAMERA_ENDPOINT, &directed(path)).await;

        assert_eq!(input["prompt"], PROMPT, "nothing is said of it: {what}");
        assert_eq!(input["duration"], 14.375);
        let poses = &input["camera_poses"];
        assert_eq!(
            poses["convention"], "blender",
            "it looks down −Z, with Y up"
        );
        let poses: Vec<[[f64; 4]; 4]> = serde_json::from_value(poses["c2w"].clone()).unwrap();
        assert_eq!(poses.len(), 345, "one for each Frame");
        let scale = input["camera_poses_scale"].as_f64().unwrap();
        let focused = first.camera.focus_distance.value();
        assert!((scale * focused - 1.0).abs() < 1e-9, "{what}");
        for CameraKey { time, camera } in samples {
            let frame = time.checked_mul(Rational::whole(24)).unwrap();
            let (1, Some(pose)) = (frame.den(), poses.get(frame.num() as usize)) else {
                continue;
            };
            // All of them hold their first key before it.
            let found = times(to_the_world(&first.camera), *pose);
            let expected = to_the_world(&camera);
            let mut pairs = found.iter().flatten().zip(expected.iter().flatten());
            assert!(
                pairs.all(|(a, b)| (a - b).abs() < 2e-5),
                "{what}, at {time} s: {found:?} is not {expected:?}"
            );
            compared += 1;
        }
    }
    assert!(compared > 30, "{compared}");
}

fn go(direction: MoveDirection, amount: f64, start: i64) -> CameraMove {
    CameraMove {
        direction,
        amount: Millionths::new(amount).unwrap(),
        start: Rational::whole(start),
        end: Rational::whole(start + 1),
    }
}

/// By hand: in the vendor's axes X is to the camera's right. This one looks
/// along the world's −X, so its right is the world's −Z.
#[tokio::test]
async fn a_camera_that_goes_right_comes_out_going_right() {
    let vendor = vendor();
    let provider = fal(vendor.port());
    let key = |second, position: [i64; 3]| CameraKey {
        time: Rational::whole(second),
        camera: Camera {
            position: position.map(|metres| Millionths::new(metres as f64).unwrap()),
            rotation: [0.0, 0.5_f64.sqrt(), 0.0, 0.5_f64.sqrt()]
                .map(|part| Millionths::new(part).unwrap()),
            ..Camera::default()
        },
    };
    let path = CameraPath::new(vec![key(0, [5, 1, 3]), key(1, [5, 1, 1])]).unwrap();

    let input = sent_for(&*provider, &vendor, CAMERA_ENDPOINT, &directed(path)).await;

    let poses = &input["camera_poses"]["c2w"];
    let pose: [[f64; 4]; 4] = serde_json::from_value(poses[344].clone()).unwrap();
    let moved = pose.map(|row| row[3]);
    for (found, expected) in moved.into_iter().zip([2.0, 0.0, 0.0, 1.0]) {
        assert!((found - expected).abs() < 1e-5, "{moved:?}");
    }
}

/// One plain sentence for each Move, after the user's prompt.
#[tokio::test]
async fn every_other_video_endpoint_is_told_the_moves_in_words() {
    let moves = [
        go(MoveDirection::DollyIn, 1.5, 0),
        go(MoveDirection::PanLeft, 30.0, 1),
    ];
    let moving = CameraPath::default().with_moves(&moves).unwrap();
    let said = "\n\nThe camera moves forward by 1.5 m, from second 0 to second 1. \
                The camera pans left by 30 degrees, from second 1 to second 2.";
    let dir = tempfile::tempdir().unwrap();
    let ana = pictures(dir.path(), 2);
    let vendor = vendor();
    let provider = fal(vendor.port());
    let mut told = 0;
    for endpoint in provider.endpoints() {
        for capability in [Capability::TextToVideo, Capability::ImageToVideo] {
            if !endpoint.offers(capability) || endpoint.limits.camera != CameraForm::Words {
                continue;
            }
            let needed = endpoint.limits.characters.needed;
            for (path, said) in [
                (Some(&moving), said),
                (Some(&CameraPath::default()), ""),
                (None, ""),
            ] {
                let mut request = common::fal::video(PROMPT);
                if capability == Capability::ImageToVideo {
                    request = animation(&picture(), PROMPT, 0);
                }
                let (JobRequest::TextToVideo {
                    camera,
                    duration,
                    resolution,
                    frame_size,
                    ..
                }
                | JobRequest::ImageToVideo {
                    camera,
                    duration,
                    resolution,
                    frame_size,
                    ..
                }) = &mut request
                else {
                    unreachable!("it is a video");
                };
                *camera = path.cloned();
                *duration = Rational::whole(4);
                *resolution = Resolution::new(720);
                *frame_size = studio_core::Format::new(1280, 720).unwrap();
                if needed {
                    request = showing(request, &[("Ana", &ana)]);
                }

                let input = sent_for(&*provider, &vendor, &endpoint.id.0, &request).await;

                let prompt = input["prompt"].as_str().unwrap();
                let after = format!("{PROMPT}{said}");
                let before = prompt.strip_suffix(&after);
                let before = before.unwrap_or_else(|| panic!("{}: {prompt}", endpoint.id));
                assert_eq!(before.is_empty(), !needed, "{}: {prompt}", endpoint.id);
            }
            told += 1;
        }
    }
    assert!(told >= 8, "{told}");
}

/// The Node `id` as it compiles.
fn compiled(film: &mut Film<'_>, id: NodeId) -> DagNode {
    let (project, shot) = (film.project, film.shot);
    let Reply::Compiled { dag, .. } = film.send(Command::Compile {
        project,
        owner: shot.into(),
    }) else {
        panic!("expected a DAG");
    };
    dag.nodes.into_iter().find(|node| node.id == id).unwrap()
}

fn lost(node: &DagNode) -> Vec<CameraLoss> {
    let lost = node.warnings.iter().filter_map(|warning| match warning {
        CompileWarning::CameraLoss { loss } => Some(*loss),
        _ => None,
    });
    lost.collect()
}

/// With a fal key and nothing else, a camera that moves goes to the Endpoint
/// that follows it. That one changes no lens, and says so.
#[test]
fn a_moving_camera_is_routed_to_the_endpoint_that_follows_it() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let film = &mut Film::new(studio, root.bundles(), 24, (1280, 720));
    let text = ParamValue::Text(PROMPT.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let still = film.add("text_to_image", []);
    let five = ParamValue::Rational(Rational::whole(5));
    let video = film.add("image_to_video", [("duration", five)]);
    let set = film.add("set_source", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.connect((set, "camera"), (video, "camera"));
    film.set_output(video);
    assert_eq!(compiled(film, video).camera, None, "it never moves");

    let mut direct = |moves: Vec<CameraMove>| {
        let (project, shot) = (film.project, film.shot);
        film.send(Command::ApplyCameraMoves {
            project,
            shot,
            moves,
        });
        compiled(film, video)
    };
    let dolly = go(MoveDirection::DollyIn, 1.0, 0);

    let node = direct(vec![dolly]);

    assert_eq!(node.endpoint.as_ref().unwrap().id.0, CAMERA_ENDPOINT);
    assert_eq!(node.camera, Some(CameraForm::Path { lens: false }));
    assert_eq!(lost(&node), []);
    // 124 Frames are the first length of at least five seconds.
    let length = ParamValue::Rational(Rational::new(124, 24).unwrap());
    assert_eq!(node.params["duration"], length);

    let zoom = CameraMove {
        direction: MoveDirection::ZoomIn,
        amount: Millionths::new(1.5).unwrap(),
        ..dolly
    };
    let node = direct(vec![dolly, zoom]);
    assert_eq!(node.endpoint.as_ref().unwrap().id.0, CAMERA_ENDPOINT);
    assert_eq!(lost(&node), [CameraLoss::LensChange]);
}

/// It is made for cameras that move, and its videos have the shape of their
/// first image. Both are known before anything is run or sent.
#[test]
fn what_that_endpoint_cannot_do_is_known_at_compile() {
    let vendor = Loopback::replay([]);
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(vendor.port()));
    let mut studio = InProcess::new(&root.engine);
    studio
        .request(Request::new(set(studio_ml::FAL, KEY)))
        .unwrap();
    // Of the video Endpoints, only this one says nothing of 4:5.
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (1080, 1350));
    let (project, shot) = (film.project, film.shot);
    let words = ParamValue::Text(PROMPT.to_owned());
    let prompt = film.add("prompt", [("text", words)]);
    let photo = film.import(&picture());
    let photo = film.add("asset_source", [("asset", ParamValue::Asset(photo))]);
    let video = film.add("image_to_video", []);
    let set = film.add("set_source", []);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((photo, "media"), (video, "first_image"));
    film.set_output(video);
    let why_not = |node: &DagNode| {
        let mut rejected = node.rejected.iter();
        let found = rejected.find(|rejected| rejected.endpoint.0 == CAMERA_ENDPOINT);
        found.expect("it is ruled out").reason.to_string()
    };

    let without = compiled(film, video);
    film.connect((set, "camera"), (video, "camera"));
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: vec![go(MoveDirection::DollyIn, 1.0, 0)],
    });
    let node = compiled(film, video);

    assert_eq!(
        why_not(&without),
        "it makes nothing without a camera that moves"
    );
    assert_eq!(node.camera, Some(CameraForm::Words));
    let why = why_not(&node);
    assert!(
        why.starts_with("its videos have the shape of their first image"),
        "{why}"
    );
}
