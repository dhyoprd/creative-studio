//! Ticket #131: faces on this machine. Detection runs on YuNet's real
//! weights, embedding on a small stand-in for SFace. What both say is compared
//! with what OpenCV's own implementations say of the same photo with the same
//! weights.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::jobs::{Workspace, decode, failure, made, media, run, submit_and_finish};
use common::local::{Local, endpoint, ml_fixture, rembrandts_landmarks};
use studio_app::nodes::node_types;
use studio_core::{
    CancelOutcome, CancelSignal, Capability, ColorMeta, ColorRange, Face, FaceEmbedding,
    FaceLandmarks, Faces, FailureKind, Frame, FrameRequest, FrameStream, JobOutput, JobPhase,
    JobRequest, JobStatus, MediaError, MediaReader, MediaRef, MediaSpec, MediaWriter, PixelFormat,
    Point, Provider, ProviderError, Rational, Value, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::local::{SFACE, YUNET};
use studio_ml::weights::fixtures::FACE;

/// The photo's size, in pixels.
const WIDTH: u32 = 256;
const HEIGHT: u32 = 288;

/// The box around the photo's one face as OpenCV's own `FaceDetectorYN` finds
/// it, in pixels: left, top, right and bottom, and how sure it is.
const BOUNDS: [f32; 4] = [94.571_44, 83.912_74, 151.476_35, 158.947_61];
const SCORE: f32 = 0.924_926_9;

fn photo() -> PathBuf {
    ml_fixture("rembrandt.png")
}

/// The one value that `request` finds on the Endpoint `id` of `local`.
async fn find(local: &Local, id: &str, request: &JobRequest, file: &Path) -> Value {
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[file]);
    let endpoint = endpoint(&*provider, id);
    let statuses = run(&*provider, &endpoint, request, &workspace).await;
    match made(&statuses) {
        [JobOutput::Value(value)] => value.clone(),
        other => panic!("expected one value, got {other:?}"),
    }
}

/// The faces in the image or video in `file`.
async fn faces(local: &Local, file: &Path) -> Faces {
    let request = JobRequest::FaceDetection { media: media(file) };
    match find(local, YUNET, &request, file).await {
        Value::Faces(faces) => faces,
        other => panic!("expected faces, got {other:?}"),
    }
}

/// The embedding of the face with `landmarks` in the image in `file`.
async fn embedding(
    local: &Local,
    id: &str,
    file: &Path,
    landmarks: FaceLandmarks,
) -> FaceEmbedding {
    let crop = media(file);
    let request = JobRequest::FaceEmbedding { crop, landmarks };
    match find(local, id, &request, file).await {
        Value::FaceEmbedding(embedding) => embedding,
        other => panic!("expected an embedding, got {other:?}"),
    }
}

/// How much alike two embeddings are: 1 if they are the same.
fn alike(a: &FaceEmbedding, b: &FaceEmbedding) -> f32 {
    assert_eq!(a.numbers().len(), b.numbers().len());
    a.numbers().zip(b.numbers()).map(|(a, b)| a * b).sum()
}

/// A dark grey picture of `width` × `height` with the photo at each of
/// `places`, by its top left corner.
fn scene(width: u32, height: u32, places: &[(u32, u32)]) -> Frame {
    let photo = decode(&photo(), PixelFormat::Rgb8).1.remove(0);
    let mut data = vec![40; (3 * width * height) as usize];
    let line = 3 * WIDTH as usize;
    for (left, top) in places {
        for (row, pixels) in photo.data.chunks_exact(line).enumerate() {
            let start = 3 * ((*top as usize + row) * width as usize + *left as usize);
            data[start..start + line].copy_from_slice(pixels);
        }
    }
    Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data,
    }
}

/// Writes a video of `scenes`, 24 a second.
fn film(file: &Path, scenes: Vec<Frame>) {
    let rate = Rational::whole(24);
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: scenes[0].width,
        height: scenes[0].height,
        frame_rate: rate,
        format: scenes[0].format,
        color: scenes[0].color,
    };
    let mut sink = Writer::new().create(file, &encoding).unwrap();
    for (n, mut frame) in scenes.into_iter().enumerate() {
        frame.pts = Rational::new(n as i64, 24).unwrap();
        sink.write_frame(&frame).unwrap();
    }
    sink.finish().unwrap();
}

/// Whether `face` is where the photo's is if the photo is at `place` in a
/// picture of `width` × `height`, give or take `off` pixels.
#[track_caller]
fn assert_is_there(face: &Face, place: (u32, u32), (width, height): (u32, u32), off: f32) {
    let shift = |point: [f32; 2]| [point[0] + place.0 as f32, point[1] + place.1 as f32];
    let pixels = |point: Point, width: u32, height: u32| {
        [
            point.x.share() * width as f32,
            point.y.share() * height as f32,
        ]
    };
    let corners = [[BOUNDS[0], BOUNDS[1]], [BOUNDS[2], BOUNDS[3]]];
    let landmarks = rembrandts_landmarks().points();
    let landmarks = landmarks.map(|point| pixels(point, WIDTH, HEIGHT));
    let expected = corners.into_iter().chain(landmarks).map(shift);
    let found = [face.top_left, face.bottom_right];
    let found = found.into_iter().chain(face.landmarks.points());
    for (found, expected) in found.zip(expected) {
        let found = pixels(found, width, height);
        let near = found
            .iter()
            .zip(&expected)
            .all(|(a, b)| (a - b).abs() < off);
        assert!(near, "{found:?} is not {expected:?}: {face:?}");
    }
}

#[tokio::test]
async fn it_finds_the_face_opencv_finds_and_where() {
    let found = faces(&Local::with_face_detection(), &photo()).await;

    let [frame] = found.frames() else {
        panic!("an image has one Frame, not {}", found.frames().len());
    };
    assert_eq!(frame.pts, Rational::ZERO);
    let [face] = &frame.faces[..] else {
        panic!("one face, not {:?}", frame.faces);
    };
    assert!((face.confidence.share() - SCORE).abs() < 1e-5, "{face:?}");
    // A place is rounded to a millionth of the photo, and CPUs round too.
    assert_is_there(face, (0, 0), (WIDTH, HEIGHT), 1e-3);
}

#[tokio::test]
async fn a_video_gives_the_faces_of_each_frame_at_its_time() {
    let local = Local::with_face_detection();
    let file = local.dir.path().join("film.mkv");
    let size = (600, 350);
    let places = [
        vec![(10, 20)],
        vec![(200, 50)],
        vec![],
        vec![(10, 20), (330, 40)],
    ];
    let scenes = places.iter().map(|at| scene(size.0, size.1, at));
    film(&file, scenes.collect());

    let found = faces(&local, &file).await;

    // The file keeps times to the millisecond.
    let decoded = decode(&file, PixelFormat::Rgb8).1;
    let times: Vec<_> = decoded.iter().map(|frame| frame.pts).collect();
    let seen: Vec<_> = found.frames().iter().map(|frame| frame.pts).collect();
    assert_eq!(seen, times);
    assert_eq!(seen.len(), places.len());
    for (n, (frame, places)) in found.frames().iter().zip(&places).enumerate() {
        let mut faces = frame.faces.clone();
        assert_eq!(faces.len(), places.len(), "Frame {n}: {faces:?}");
        assert!(faces.is_sorted_by_key(|face| std::cmp::Reverse(face.confidence)));
        faces.sort_by_key(|face| face.top_left.x);
        for (face, place) in faces.iter().zip(places) {
            // What is around a face changes a little of what the Model says.
            assert_is_there(face, *place, size, 4.0);
        }
    }
}

/// The Model sees no picture larger than 640 pixels, and says of a larger one
/// where the face is all the same.
#[tokio::test]
async fn a_face_in_a_large_picture_is_where_it_is_in_that() {
    let local = Local::with_face_detection();
    let file = local.dir.path().join("large.png");
    let size = (1700, 900);
    let place = (1300, 500);
    let picture = scene(size.0, size.1, &[place]);
    Writer::new().write_still(&file, &picture).unwrap();

    let found = faces(&local, &file).await;

    let [face] = &found.frames()[0].faces[..] else {
        panic!("one face, not {:?}", found.frames()[0].faces);
    };
    assert_is_there(face, place, size, 6.0);
}

/// A reader of a video without end, which counts the Frames it was asked for.
/// It has the one after `ready` only once the Job is cancelled.
#[derive(Clone)]
struct Endless {
    asked: Arc<AtomicUsize>,
    ready: usize,
    cancel: CancelSignal,
}

struct EndlessFrames {
    spec: MediaSpec,
    reader: Endless,
}

impl MediaReader for Endless {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        Reader::new(Decoding::Software).probe(file)
    }

    fn open(&self, file: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Ok(Box::new(EndlessFrames {
            spec: self.probe(file)?,
            reader: self.clone(),
        }))
    }
}

impl FrameStream for EndlessFrames {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, _: Rational) -> Result<(), MediaError> {
        unreachable!("it goes from the first Frame to the last")
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        let n = self.reader.asked.fetch_add(1, Ordering::SeqCst);
        assert!(n <= self.reader.ready, "it was cancelled");
        let began = Instant::now();
        while n == self.reader.ready && !self.reader.cancel.is_cancelled() {
            assert!(began.elapsed() < Duration::from_secs(60), "never cancelled");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pts = Rational::new(n as i64, 24).unwrap();
        Ok(Some(Frame {
            pts,
            ..scene(320, 320, &[])
        }))
    }

    fn frame_at(&mut self, _: Rational) -> Result<Option<Frame>, MediaError> {
        unreachable!("it goes from the first Frame to the last")
    }
}

#[tokio::test]
async fn a_video_is_read_frame_by_frame_with_progress_and_stops_when_cancelled() {
    let local = Local::with_face_detection();
    let provider = local.provider();
    let file = local.dir.path().join("film.mkv");
    film(&file, vec![scene(320, 320, &[]); 10]);
    let mut workspace = Workspace::with_inputs(&[&file]);
    let asked = Arc::new(AtomicUsize::new(0));
    workspace.workspace.media_reader = Arc::new(Endless {
        asked: asked.clone(),
        ready: 4,
        cancel: workspace.workspace.cancel.clone(),
    });
    let endpoint = endpoint(&*provider, YUNET);
    let request = JobRequest::FaceDetection {
        media: media(&file),
    };
    let submitted = provider.submit(&endpoint, &request, &workspace.workspace);
    let job = submitted.await.unwrap();

    // Four of ten Frames, and it waits for the fifth.
    let began = Instant::now();
    loop {
        let status = provider.poll(&job, &workspace.workspace).await.unwrap();
        match status {
            JobStatus::Running { progress: 0.4 } => break,
            JobStatus::Running { progress } if progress < 0.4 => {}
            other => panic!("expected progress, got {other:?}"),
        }
        assert!(began.elapsed() < Duration::from_secs(60), "never so far");
    }
    let cancelled = provider.cancel(&job).await;

    assert_eq!(cancelled, Ok(CancelOutcome::Honoured));
    // It asked for none after that.
    assert_eq!(asked.load(Ordering::SeqCst), 5);
    assert_eq!(workspace.reported.phases(), [JobPhase::Running]);
    assert!(workspace.is_empty());
}

#[tokio::test]
async fn a_video_with_too_many_frames_is_refused_before_it_is_read() {
    let local = Local::with_face_detection();
    let provider = local.provider();
    let file = local.dir.path().join("film.mkv");
    film(&file, vec![scene(320, 320, &[])]);
    let mut workspace = Workspace::with_inputs(&[&file]);
    let MediaRef { blob, spec } = media(&file);
    let MediaSpec::Video(mut long) = spec else {
        panic!("it is a video");
    };
    long.frames = Faces::MOST_FRAMES as u64 + 1;
    let long = MediaRef {
        blob,
        spec: MediaSpec::Video(long),
    };
    workspace.workspace.inputs[0].media = long.clone();
    let asked = Arc::new(AtomicUsize::new(0));
    workspace.workspace.media_reader = Arc::new(Endless {
        asked: asked.clone(),
        ready: 0,
        cancel: CancelSignal::default(),
    });
    let endpoint = endpoint(&*provider, YUNET);
    let request = JobRequest::FaceDetection { media: long };

    let failed = failure(&*provider, &endpoint, &request, &workspace).await;

    assert_eq!(failed.kind, Some(FailureKind::InvalidRequest));
    assert!(failed.reason.contains("60000 Frames"), "{failed}");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// `reference/faces.py` made the expected embedding with OpenCV's own
/// `FaceRecognizerSF`, on the same weights.
#[tokio::test]
async fn it_embeds_a_face_as_opencv_does() {
    let expected = std::fs::read(ml_fixture("face/expected.json")).unwrap();
    let expected = serde_json::from_slice(&expected).unwrap();
    let local = Local::with_face_embedding();

    let made = embedding(&local, FACE, &photo(), rembrandts_landmarks()).await;

    let alike = alike(&made, &expected);
    assert!(alike > 0.9999, "{alike}");
}

/// The crop can be cut in any way, as the landmarks say where the face is.
#[tokio::test]
async fn the_same_face_in_another_crop_has_the_same_embedding() {
    let local = Local::with_face_embedding();
    let file = local.dir.path().join("crop.png");
    let (size, place) = ((600, 350), (300, 40));
    let crop = scene(size.0, size.1, &[place]);
    Writer::new().write_still(&file, &crop).unwrap();
    let there = rembrandts_landmarks().points().map(|point| {
        let x = point.x.share() * WIDTH as f32 + place.0 as f32;
        let y = point.y.share() * HEIGHT as f32 + place.1 as f32;
        Point::new(x / size.0 as f32, y / size.1 as f32).unwrap()
    });

    let first = embedding(&local, FACE, &photo(), rembrandts_landmarks()).await;
    let second = embedding(&local, FACE, &file, there.into()).await;

    let alike = alike(&first, &second);
    assert!(alike > 0.9999, "{alike}");
}

/// Biometric data: whatever shows a Job's status shows none of it.
#[tokio::test]
async fn an_embedding_is_in_no_file_and_in_no_debug_output() {
    let local = Local::with_face_embedding();
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[&photo()]);
    let endpoint = endpoint(&*provider, FACE);
    let request = JobRequest::FaceEmbedding {
        crop: media(&photo()),
        landmarks: rembrandts_landmarks(),
    };

    let statuses = run(&*provider, &endpoint, &request, &workspace).await;

    let shown = format!("{:?}", made(&statuses));
    assert_eq!(shown, "[Value(FaceEmbedding(FaceEmbedding(128 numbers)))]");
    assert!(workspace.is_empty());
}

/// The engine says so once it has a Job's result, which is then nowhere but
/// in the open project.
#[tokio::test]
async fn nothing_is_left_of_a_job_that_is_to_be_forgotten() {
    let local = Local::with_face_embedding();
    let provider = local.provider();
    let workspace = Workspace::with_inputs(&[&photo()]);
    let endpoint = endpoint(&*provider, FACE);
    let request = JobRequest::FaceEmbedding {
        crop: media(&photo()),
        landmarks: rembrandts_landmarks(),
    };
    let (job, statuses) = submit_and_finish(&*provider, &endpoint, &request, &workspace).await;
    assert_eq!(made(&statuses).len(), 1);

    provider.forget(&job);

    let polled = provider.poll(&job, &workspace.workspace).await;
    let unknown = ProviderError::UnknownJob { job: job.id };
    assert_eq!(polled, Err(unknown));
}

/// Their first users come later, and ask for them outside a Run.
#[test]
fn no_node_type_asks_for_faces() {
    let types = node_types();
    let asked: Vec<_> = types.descriptors().filter_map(|t| t.capability).collect();

    assert!(asked.contains(&Capability::DepthEstimation), "{asked:?}");
    for capability in [Capability::FaceDetection, Capability::FaceEmbedding] {
        assert!(!asked.contains(&capability), "{asked:?}");
    }
}

/// `studio-ml/reference/README.md` says how to run it.
#[tokio::test]
#[ignore = "needs SFace's real weights, which are too large for CI"]
async fn with_its_real_weights_sface_says_what_opencv_says() {
    let file = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let expected = std::fs::read(file("SFACE_EXPECTED")).unwrap();
    let expected = serde_json::from_slice(&expected).unwrap();
    let local = Local::with_file(SFACE, &file("SFACE_WEIGHTS"));

    let made = embedding(&local, SFACE, &photo(), rembrandts_landmarks()).await;

    let alike = alike(&made, &expected);
    println!("alike: {alike}");
    assert!(alike > 0.999, "{alike}");
}
