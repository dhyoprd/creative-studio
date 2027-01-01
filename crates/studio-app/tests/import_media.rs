//! Ticket #45: importing local media as Assets, byte-exact and deduplicated
//! by BLAKE3 hash, through the in-process Command/Event API of the test
//! composition root.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use studio_core::api::{Command, Event, Mutation, Reply};
use studio_core::{
    Asset, AssetId, BlobHash, Correction, Error, MediaKind, MediaSpec, Millionths, ProjectId,
    Rational, Revision,
};

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

fn import(root: &TestRoot, project: ProjectId, path: &Path) -> Result<(Revision, AssetId), Error> {
    match root.send(Command::ImportMedia {
        project,
        path: path.to_owned(),
    })? {
        Reply::AssetImported { revision, asset } => Ok((revision, asset)),
        other => panic!("expected AssetImported, got {other:?}"),
    }
}

fn assets(root: &TestRoot, project: ProjectId) -> Vec<Asset> {
    root.snapshot(project).project.assets
}

/// Every file under the bundle's blob folder.
fn blob_files(bundle: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&bundle.join("blobs"), &mut out);
    out.sort();
    out
}

#[test]
fn importing_a_video_creates_an_asset_with_its_blob_kind_and_probed_spec() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let events = root.engine.subscribe();
    let source = fixture("counter-h264.mp4");

    let (revision, asset) = import(&root, project, &source).unwrap();

    assert_eq!(revision, Revision(1));
    let [imported] = assets(&root, project).try_into().unwrap();
    assert_eq!(imported.id, asset);
    assert_eq!(imported.name, "counter-h264.mp4");
    assert_eq!(imported.kind(), MediaKind::Video);
    let MediaSpec::Video(video) = &imported.spec else {
        panic!("expected a video spec, got {:?}", imported.spec);
    };
    assert_eq!((video.width, video.height), (64, 48));
    assert_eq!(video.codec, "h264");
    assert_eq!(video.frame_rate, Rational::new(30000, 1001).unwrap());
    assert_eq!(video.frames, 30);
    assert_eq!(video.duration, Rational::new(1001, 1000).unwrap());
    // Byte-exact, named by its BLAKE3 hash.
    let bytes = std::fs::read(&source).unwrap();
    assert_eq!(imported.blob, BlobHash::of(&bytes));
    let [blob] = blob_files(&bundle).try_into().unwrap();
    assert_eq!(blob.file_name().unwrap(), imported.blob.to_hex().as_str());
    assert_eq!(std::fs::read(blob).unwrap(), bytes);
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [Event::Changed {
            project,
            revision: Revision(1),
            what: Mutation::ImportMedia,
        }]
    );
}

#[test]
fn importing_a_still_creates_an_image_asset() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");

    import(&root, project, &fixture("quadrants.png")).unwrap();
    import(&root, project, &fixture("quadrants.jpg")).unwrap();

    let specs: Vec<_> = assets(&root, project)
        .into_iter()
        .map(|asset| (asset.name, asset.spec))
        .collect();
    let image = |codec: &str| {
        MediaSpec::Image(studio_core::ImageSpec {
            width: 64,
            height: 48,
            codec: codec.to_owned(),
        })
    };
    assert_eq!(
        specs,
        [
            ("quadrants.png".to_owned(), image("png")),
            ("quadrants.jpg".to_owned(), image("jpeg")),
        ]
    );
}

/// `studio-3d`'s fixtures. The chair is 1 m high.
fn in_three_d(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-3d/tests/fixtures")
        .join(name)
}

#[test]
fn importing_a_mesh_creates_an_asset_with_its_facts() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let source = in_three_d("chair.glb");

    import(&root, project, &source).unwrap();

    let [chair] = assets(&root, project).try_into().unwrap();
    assert_eq!(chair.name, "chair.glb");
    let MediaSpec::Mesh(mesh) = &chair.spec else {
        panic!("expected a mesh, got {:?}", chair.spec);
    };
    assert_eq!((mesh.triangles, mesh.materials), (48, 2));
    assert_eq!(mesh.bounds.to[1], Millionths::ONE);
    assert!(!mesh.animated);
    assert_eq!(chair.correction, Correction::NONE);
    let [blob] = blob_files(&bundle).try_into().unwrap();
    assert_eq!(std::fs::read(blob).unwrap(), std::fs::read(source).unwrap());

    // It is read back as it was.
    root.send(Command::CloseProject { project }).unwrap();
    let (project, _) = root.open(&bundle).unwrap();
    assert_eq!(assets(&root, project), [chair]);
}

/// Its format says how it is turned, and a glTF's that it isn't.
#[test]
fn importing_a_splat_sets_it_upright() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    for name in ["splat.ply", "splat.spz", "splat.glb"] {
        import(&root, project, &in_three_d(name)).unwrap();
    }

    let splats = assets(&root, project);

    for splat in &splats {
        let MediaSpec::Splat(spec) = &splat.spec else {
            panic!("expected a splat, got {:?}", splat.spec);
        };
        assert_eq!((spec.gaussians, spec.degree), (5, 3));
        assert_eq!(splat.correction, spec.upright);
        // The same one in each, which is 2 m high and stands on the ground.
        let bounds = spec.bounds.corrected(&splat.correction);
        assert_eq!(bounds.from[1], Millionths::ZERO, "{}", splat.name);
        assert_eq!(
            bounds.to,
            [0.5, 2.0, 3.0].map(|side| Millionths::new(side).unwrap())
        );
    }
    let is_turned = |splat: &Asset| splat.correction != Correction::NONE;
    let turned: Vec<bool> = splats.iter().map(is_turned).collect();
    assert_eq!(turned, [true, true, false]);

    // They are read back as they were.
    root.send(Command::CloseProject { project }).unwrap();
    let (project, _) = root.open(&bundle).unwrap();
    assert_eq!(assets(&root, project), splats);
}

#[test]
fn a_gltf_and_its_parts_become_one_blob() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");

    import(&root, project, &in_three_d("chair/chair.gltf")).unwrap();

    let [chair] = assets(&root, project).try_into().unwrap();
    assert_eq!(chair.name, "chair.gltf");
    assert!(matches!(&chair.spec, MediaSpec::Mesh(mesh) if mesh.triangles == 48));
    let [blob] = blob_files(&bundle).try_into().unwrap();
    assert!(std::fs::read(blob).unwrap().starts_with(b"glTF"));
}

#[test]
fn a_gltf_that_misses_a_part_imports_nothing_and_names_it() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let alone = root.bundles().join("chair.gltf");
    std::fs::copy(in_three_d("chair/chair.gltf"), &alone).unwrap();

    let refused = import(&root, project, &alone).unwrap_err();

    let Error::MediaUnsupported { path, reason } = refused else {
        panic!("expected MediaUnsupported, got {refused:?}");
    };
    assert_eq!(path, alone);
    assert!(reason.contains("parts/seat.bin"), "{reason}");
    assert!(reason.contains("missing"), "{reason}");
    assert_eq!(blob_files(&bundle), Vec::<PathBuf>::new());
}

#[test]
fn importing_the_same_bytes_twice_reuses_one_blob() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let copy = root.bundles().join("renamed copy.webm");
    std::fs::copy(fixture("counter-vp9.webm"), &copy).unwrap();

    let (_, first) = import(&root, project, &fixture("counter-vp9.webm")).unwrap();
    let (_, second) = import(&root, project, &copy).unwrap();

    let [a, b] = assets(&root, project).try_into().unwrap();
    assert_ne!(first, second, "two imports are two Assets");
    assert_eq!((a.id, b.id), (first, second));
    assert_eq!(a.blob, b.blob);
    assert_eq!(b.name, "renamed copy.webm");
    assert_eq!(blob_files(&bundle).len(), 1, "{:?}", blob_files(&bundle));
}

#[test]
fn a_file_that_cannot_be_read_or_is_not_media_imports_nothing() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let notes = root.bundles().join("notes.mp4");
    std::fs::write(&notes, "not media at all").unwrap();
    // A WAV's header, with no sound after it.
    let silent = root.bundles().join("silent.wav");
    let tone = std::fs::read(fixture("tone.wav")).unwrap();
    std::fs::write(&silent, &tone[..44]).unwrap();
    let missing = root.bundles().join("missing.mov");
    let folder = root.bundles().to_owned();
    let events = root.engine.subscribe();

    let unreadable = [&missing, &folder].map(|path| import(&root, project, path));
    let unsupported = [&notes, &silent].map(|path| import(&root, project, path));

    for (path, result) in [&missing, &folder].iter().zip(unreadable) {
        match result {
            Err(Error::MediaUnreadable { path: reported, .. }) => assert_eq!(&reported, *path),
            other => panic!(
                "{}: expected MediaUnreadable, got {other:?}",
                path.display()
            ),
        }
    }
    for result in unsupported {
        assert!(
            matches!(result, Err(Error::MediaUnsupported { .. })),
            "{result:?}"
        );
    }
    let snapshot = root.snapshot(project);
    assert_eq!(snapshot.revision, Revision(0));
    assert_eq!(snapshot.project.assets, []);
    assert_eq!(blob_files(&bundle), Vec::<PathBuf>::new());
    assert_eq!(events.try_iter().count(), 0);
    assert_eq!(
        Error::MediaUnsupported {
            path: notes,
            reason: String::new()
        }
        .code(),
        1601
    );
}

#[test]
fn an_import_is_undone_and_redone_like_any_mutation() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    import(&root, project, &fixture("quadrants.png")).unwrap();
    let imported = assets(&root, project);

    let undone = root.undo(project).unwrap();
    let after_undo = assets(&root, project);
    let redone = root.redo(project).unwrap();
    let after_redo = assets(&root, project);

    assert_eq!((undone, redone), (Revision(2), Revision(3)));
    assert_eq!(after_undo, []);
    assert_eq!(after_redo, imported, "the same Asset, id and blob");
    let (_, next) = import(&root, project, &fixture("quadrants.jpg")).unwrap();
    assert_eq!(next, AssetId(imported[0].id.0 + 1), "ids are never reused");
}

#[test]
fn assets_persist_and_stray_blobs_are_swept_when_the_project_opens() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    import(&root, project, &fixture("counter-vp9.webm")).unwrap();
    import(&root, project, &fixture("quadrants.png")).unwrap();
    root.undo(project).unwrap(); // leaves the still's blob unreferenced
    let kept = assets(&root, project);
    root.send(Command::CloseProject { project }).unwrap();
    // What a crash between writing a blob and committing its row leaves.
    let stray = BlobHash::of(b"stray");
    let stray_path = bundle
        .join("blobs")
        .join(&stray.to_hex()[..2])
        .join(stray.to_hex());
    std::fs::create_dir_all(stray_path.parent().unwrap()).unwrap();
    std::fs::write(&stray_path, b"stray").unwrap();
    std::fs::create_dir_all(bundle.join("blobs/.staging")).unwrap();
    std::fs::write(bundle.join("blobs/.staging/partial"), b"half a file").unwrap();

    let root = root.restart();
    let (reopened, _) = root.open(&bundle).unwrap();

    assert_eq!(assets(&root, reopened), kept);
    let [blob] = blob_files(&bundle).try_into().unwrap();
    assert_eq!(blob.file_name().unwrap(), kept[0].blob.to_hex().as_str());
    let (_, next) = import(&root, reopened, &fixture("quadrants.jpg")).unwrap();
    assert_eq!(next, AssetId(3), "ids stay unique across reopening");
}

#[test]
fn a_bundle_missing_an_assets_blob_is_refused_as_damaged() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    import(&root, project, &fixture("quadrants.png")).unwrap();
    root.send(Command::CloseProject { project }).unwrap();
    for blob in blob_files(&bundle) {
        std::fs::remove_file(blob).unwrap();
    }

    let refused = root.open(&bundle);

    assert!(
        matches!(refused, Err(Error::NotAProject { .. })),
        "{refused:?}"
    );
}

#[test]
fn an_import_expecting_a_stale_revision_copies_nothing() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    root.set_script(project, "Draft one.").unwrap();

    let refused = root.send_at(
        Revision(0),
        Command::ImportMedia {
            project,
            path: fixture("quadrants.png"),
        },
    );

    assert_eq!(
        refused,
        Err(Error::StaleRevision {
            expected: Revision(0),
            current: Revision(1),
        })
    );
    assert_eq!(blob_files(&bundle), Vec::<PathBuf>::new());
}
