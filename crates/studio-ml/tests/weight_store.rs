//! The weight-store contract (#124, ADR-0023, ADR-0035) against the loopback
//! server: what is downloaded, how it carries on, what is refused, and what
//! two engines with one store do. Another store on the same folder is what
//! another engine is to this one, as the locks are between open files; the
//! `models` tests of `studio-app` repeat the part about dying with processes.
//! Only a build with the test feature can be pointed at the server.
#![cfg(feature = "test-provider")]

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use studio_core::{
    CancelSignal, ConsentGap, EndpointId, Licence, ModelId, ModelState, OutputRights, WeightError,
    WeightFailure, WeightFile, WeightFormat, WeightHash, WeightManifest, WeightProgress,
    WeightStore,
};
use studio_ml::ProvidersConfig;
use studio_ml::loopback::{Body, Fault, Loopback, Reply};
use studio_ml::weights::{Disk, Store, StoreConfig, fixtures};
use tempfile::TempDir;

/// A manifest for `bytes`, called `name` and said to be `format`.
fn manifest(name: &str, format: WeightFormat, bytes: &[u8]) -> WeightManifest {
    let digest = digest::digest(&digest::SHA256, bytes);
    WeightManifest {
        endpoint: EndpointId(format!("test/{name}")),
        model: ModelId(name.to_owned()),
        files: vec![WeightFile {
            name: name.to_owned(),
            source: format!("https://weights.example/{name}"),
            size: bytes.len() as u64,
            sha256: WeightHash::new(digest.as_ref().try_into().unwrap()),
            format,
            licence: Licence {
                id: "MIT".to_owned(),
                name: "MIT License".to_owned(),
                url: "https://opensource.org/license/mit".to_owned(),
                permissive: true,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }],
        note: None,
    }
}

const NAME: &str = "model.safetensors";
/// More than a request must bring to count as progress.
const SIZE: usize = 3 << 20;

/// A folder for stores, and the host of their weights.
struct Place {
    dir: TempDir,
    host: Loopback,
    manifests: Vec<WeightManifest>,
}

impl Place {
    /// With the file `bytes`, called `name`, at its source.
    fn with(name: &str, format: WeightFormat, bytes: Vec<u8>) -> Place {
        let manifest = manifest(name, format, &bytes);
        Place::serving(vec![manifest], vec![bytes])
    }

    /// With `files` at the sources of the files of `manifests`.
    fn serving(manifests: Vec<WeightManifest>, files: Vec<Vec<u8>>) -> Place {
        let sources = manifests.iter().flat_map(|manifest| &manifest.files);
        let served = sources.map(|file| file.source.clone()).zip(files);
        Place {
            dir: tempfile::tempdir().unwrap(),
            host: Loopback::replay([fixtures::serving(served)]),
            manifests,
        }
    }

    fn sound() -> Place {
        Place::with(NAME, WeightFormat::Safetensors, fixtures::safetensors(SIZE))
    }

    /// A sound file at a source that sends no parts and names no version.
    fn unranged(bytes: Vec<u8>) -> Place {
        let manifest = manifest(NAME, WeightFormat::Safetensors, &bytes);
        let mut host = fixtures::serving([(manifest.files[0].source.clone(), bytes)]);
        host.exchanges[0].response.headers.clear();
        Place {
            dir: tempfile::tempdir().unwrap(),
            host: Loopback::replay([host]),
            manifests: vec![manifest],
        }
    }

    /// Leaves the first `kept` bytes as an earlier download would.
    fn begin(&self, kept: usize) {
        self.host
            .script("", vec![Fault::Truncate(kept), Fault::status(404, [])]);
        failure(self.download());
        assert_eq!(self.partial(), kept as u64);
    }

    /// Another engine's store on this folder.
    fn store(&self) -> Store {
        let config = StoreConfig {
            dir: self.dir.path().join("models"),
            licences_file: self.dir.path().join("licences.json"),
            jobs_download: true,
        };
        let providers = ProvidersConfig {
            loopback_port: Some(self.host.port()),
            ..ProvidersConfig::default()
        };
        Store::new(config, self.manifests.clone(), &providers)
    }

    fn manifest(&self) -> &WeightManifest {
        &self.manifests[0]
    }

    fn download(&self) -> Result<(), WeightError> {
        self.store().download(self.manifest(), &mut on)
    }

    /// Where the complete file is, or would be.
    fn complete(&self) -> PathBuf {
        let files = self.dir.path().join("models").join("files");
        files.join(self.manifest().files[0].sha256.to_string())
    }

    /// The bytes of every partial file.
    fn partial(&self) -> u64 {
        let Ok(entries) = std::fs::read_dir(self.dir.path().join("models/partial")) else {
            return 0;
        };
        let parts = entries.map(|entry| entry.unwrap());
        parts
            .map(|entry| entry.path())
            .filter(|path| path.extension().unwrap() == "part")
            // Asked of the file and not of its entry, which on Windows keeps
            // an old size while the file is written.
            .map(|path| std::fs::metadata(path).map_or(0, |file| file.len()))
            .sum()
    }

    /// The `range` of every request so far.
    fn ranges(&self) -> Vec<Option<String>> {
        let requests = self.host.requests();
        requests
            .iter()
            .map(|request| request.header("range").map(str::to_owned))
            .collect()
    }

    /// Fails unless nothing is left of the download.
    fn assert_nothing_is_kept(&self) {
        assert!(!self.complete().exists());
        assert_eq!(self.partial(), 0);
        let status = self.store().status(self.manifest());
        assert_eq!(
            (status.state, status.disk_use),
            (ModelState::NotDownloaded, 0)
        );
    }

    fn assert_complete(&self) {
        let file = File::open(self.complete()).expect("the complete file");
        assert_eq!(file.metadata().unwrap().len(), self.manifest().size());
        assert_eq!(self.partial(), 0);
        let status = self.store().status(self.manifest());
        assert_eq!(status.state, ModelState::Downloaded);
        assert_eq!(status.disk_use, self.manifest().size());
    }
}

/// A watch that lets everything go on.
fn on(_: WeightProgress) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

fn failure(outcome: Result<(), WeightError>) -> WeightFailure {
    match outcome {
        Err(WeightError::Failed(failure)) => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// Waits until `done`, or fails.
fn until(done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(20), "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_fixtures_are_downloaded_once_and_kept_read_only_under_their_hash() {
    let dir = tempfile::tempdir().unwrap();
    let host = Loopback::replay([fixtures::host()]);
    let config = StoreConfig {
        dir: dir.path().join("models"),
        licences_file: dir.path().join("licences.json"),
        jobs_download: true,
    };
    let providers = ProvidersConfig {
        loopback_port: Some(host.port()),
        ..ProvidersConfig::default()
    };
    let store = Store::new(config, fixtures::manifests(), &providers);

    for manifest in store.manifests() {
        assert!(manifest.endpoint.0.starts_with("test/"));
        assert_eq!(store.status(manifest).state, ModelState::NotDownloaded);
        assert!(!dir.path().join("models").exists(), "looking makes nothing");
    }
    for manifest in store.manifests() {
        store.accept_licences(manifest).unwrap();
        store.download(manifest, &mut on).unwrap();
        store.download(manifest, &mut on).unwrap();
        let lease = store.open(manifest, &CancelSignal::default()).unwrap();
        for file in &manifest.files {
            let path = lease.path(&file.name);
            assert_eq!(path.file_name().unwrap(), &*file.sha256.to_string());
            assert_eq!(std::fs::read(path).unwrap(), fixtures::bytes(&file.name));
            assert!(path.metadata().unwrap().permissions().readonly());
        }
    }
    let requests = host.requests();
    // The builds of one Model share some.
    let files = store
        .manifests()
        .iter()
        .flat_map(|manifest| &manifest.files);
    let files: BTreeSet<_> = files.map(|file| file.sha256.to_string()).collect();
    assert_eq!(requests.len(), files.len(), "one for each file");
    assert!(
        requests
            .iter()
            .all(|request| request.key_header().is_none())
    );
}

#[test]
fn progress_starts_with_what_is_there_and_never_passes_the_total() {
    let place = Place::sound();
    let mut heard = Vec::new();
    place
        .host
        .script("", [Fault::Pause(SIZE / 2, Duration::from_millis(300))]);

    let mut watch = |progress: WeightProgress| {
        heard.push(progress);
        ControlFlow::Continue(())
    };
    let store = place.store();
    store.download(place.manifest(), &mut watch).unwrap();

    let total = place.manifest().size();
    assert_eq!(heard[0], WeightProgress { done: 0, total });
    assert!(heard.is_sorted_by_key(|progress| progress.done));
    assert!(
        heard
            .iter()
            .any(|progress| (1..total).contains(&progress.done))
    );
    assert!(heard.iter().all(|progress| progress.total == total));
}

#[test]
fn a_dropped_connection_carries_on_where_it_was() {
    let place = Place::sound();
    let half = SIZE / 2;
    place
        .host
        .script("", [Fault::Truncate(half), Fault::Truncate(1000)]);

    place.download().unwrap();

    place.assert_complete();
    let from = |at: usize| Some(format!("bytes={at}-"));
    assert_eq!(place.ranges(), [None, from(half), from(half + 1000)]);
    let requests = place.host.requests();
    assert_eq!(requests[1].header("if-range"), Some("\"fixture\""));
}

#[test]
fn a_source_that_keeps_breaking_off_fails_and_the_next_engine_carries_on() {
    let place = Place::sound();
    place.host.script("", vec![Fault::Truncate(1000); 3]);

    let failed = failure(place.download());

    let WeightFailure::Source { file, reason } = failed else {
        panic!("expected Source, got {failed:?}");
    };
    assert_eq!(file, NAME);
    assert!(reason.contains("weights.example"), "{reason}");
    assert_eq!(place.partial(), 3000);
    let status = place.store().status(place.manifest());
    assert_eq!(
        (status.state, status.disk_use),
        (ModelState::NotDownloaded, 3000)
    );

    place.download().unwrap();

    place.assert_complete();
    assert_eq!(
        place.ranges().last().unwrap().as_deref(),
        Some("bytes=3000-")
    );
}

/// Without this, a source that always breaks off and sends no parts would be
/// asked for the same bytes for ever.
#[test]
fn getting_the_same_bytes_again_is_no_progress() {
    let place = Place::unranged(fixtures::safetensors(SIZE));
    place.host.script("", vec![Fault::Truncate(SIZE / 2); 20]);

    assert!(matches!(
        failure(place.download()),
        WeightFailure::Source { .. }
    ));
    assert_eq!(place.host.requests().len(), 4, "one that helped, and three");
}

#[test]
fn a_source_that_sends_no_parts_or_another_file_by_now_starts_over() {
    let unranged = Place::unranged(fixtures::safetensors(SIZE));
    unranged.begin(1000);
    unranged.download().unwrap();
    unranged.assert_complete();
    assert_eq!(
        unranged.ranges().last().unwrap().as_deref(),
        Some("bytes=1000-")
    );

    // The version at the source isn't the one this is the start of. What the
    // earlier download left is no part of any version, so keeping it would
    // spoil the file.
    let place = Place::sound();
    place.begin(1000);
    let parts = place.dir.path().join("models/partial");
    let part = parts.join(format!("{}.part", place.manifest().files[0].sha256));
    std::fs::write(&part, [7; 1000]).unwrap();
    std::fs::write(part.with_extension("etag"), "\"another\"").unwrap();
    place.download().unwrap();
    place.assert_complete();
}

#[test]
fn a_source_that_refuses_the_part_or_sends_another_is_asked_for_all_of_it() {
    let another = |range: &str| {
        Fault::Answer(Reply {
            status: 206,
            headers: [("content-range".to_owned(), range.to_owned())].into(),
            body: None,
        })
    };
    let from_the_start = another(&format!("bytes 0-9/{}", fixtures::safetensors(SIZE).len()));
    for fault in [Fault::status(416, []), from_the_start, another("nonsense")] {
        let place = Place::sound();
        place.begin(1000);
        place.host.script("", [fault.clone()]);

        place.download().unwrap();

        place.assert_complete();
        assert_eq!(place.ranges().last().unwrap(), &None, "{fault:?}");
    }
}

/// Nor is a file wrong because its source sends it in small parts.
#[test]
fn a_part_shorter_than_asked_for_is_carried_on_from() {
    let place = Place::sound();
    place.begin(1000);
    let size = place.manifest().size();
    let bytes = fixtures::safetensors(SIZE);
    let part = Reply {
        status: 206,
        headers: [(
            "content-range".to_owned(),
            format!("bytes 1000-1999/{size}"),
        )]
        .into(),
        body: Some(Body::Bytes(BASE64.encode(&bytes[1000..2000]))),
    };
    place.host.script("", [Fault::Answer(part)]);

    place.download().unwrap();

    place.assert_complete();
    let last = place.ranges().pop().unwrap();
    assert_eq!(last.as_deref(), Some("bytes=2000-"));
}

#[test]
fn the_hash_covers_what_an_earlier_download_left() {
    let place = Place::sound();
    place.begin(1000);
    let parts = place.dir.path().join("models/partial");
    let part = parts.join(format!("{}.part", place.manifest().files[0].sha256));
    let mut bytes = std::fs::read(&part).unwrap();
    bytes[500] ^= 1;
    std::fs::write(&part, bytes).unwrap();

    let failed = failure(place.download());

    assert!(
        matches!(failed, WeightFailure::HashMismatch { .. }),
        "{failed:?}"
    );
    place.assert_nothing_is_kept();
}

#[test]
fn a_file_with_another_hash_is_deleted_and_both_hashes_are_named() {
    let place = Place::sound();
    place.host.script("", [Fault::Corrupt]);

    let failed = failure(place.download());

    let mut corrupted = fixtures::safetensors(SIZE);
    let middle = corrupted.len() / 2;
    corrupted[middle] ^= 0xff;
    let actual = manifest(NAME, WeightFormat::Safetensors, &corrupted).files[0].sha256;
    let expected = place.manifest().files[0].sha256;
    let mismatch = WeightFailure::HashMismatch {
        file: NAME.to_owned(),
        expected,
        actual,
    };
    assert_eq!(failed, mismatch);
    let said = failed.to_string();
    assert!(said.contains(&expected.to_string()) && said.contains(&actual.to_string()));
    place.assert_nothing_is_kept();

    place.download().unwrap();
    place.assert_complete();
}

#[test]
fn a_download_of_another_size_is_stopped_without_waiting_for_its_end() {
    for size in [SIZE as u64, 1 << 40] {
        let mut place = Place::sound();
        let sent = place.manifest().size();
        place.manifests[0].files[0].size = size;
        // Nor is there any need of a disk that could hold it.
        let store = place.store().on_disk(Arc::new(SmallDisk::with(u64::MAX)));

        let failed = failure(store.download(place.manifest(), &mut on));

        let wrong = WeightFailure::WrongSize {
            file: NAME.to_owned(),
            expected: size,
            actual: Some(sent),
        };
        assert_eq!(failed, wrong);
        place.assert_nothing_is_kept();
    }

    // This one never says how long it is, and never ends.
    let place = Place::sound();
    place.host.script("", [Fault::Endless]);
    let wrong = WeightFailure::WrongSize {
        file: NAME.to_owned(),
        expected: place.manifest().size(),
        actual: None,
    };
    assert_eq!(failure(place.download()), wrong);
    place.assert_nothing_is_kept();
}

/// Every hash here is right: the catalog itself would be wrong.
#[test]
fn what_is_no_weights_is_refused_whatever_the_manifest_says() {
    let zip = b"PK\x03\x04 archive/data.pkl and so on, as torch.save writes it".to_vec();
    let pickle = b"\x80\x02}q\x00(X\x05\x00\x00\x00layerq\x01cos\nsystem\n.".to_vec();
    let elf = b"\x7fELF\x02\x01\x01 libcustom_ops.so".to_vec();
    let mach = b"\xcf\xfa\xed\xfe libcustom_ops.dylib and some more".to_vec();
    let dll = b"MZ\x90\x00 custom_ops.dll and some more of it".to_vec();
    let refused = [
        (zip, "pickles"),
        (pickle, "pickle"),
        (elf, "library"),
        (mach, "library"),
        (dll, "library"),
        (b"no weights at all, only text".to_vec(), ""),
        (Vec::from([0; 64]), ""),
    ];
    let formats = [
        (WeightFormat::Safetensors, NAME),
        (WeightFormat::Gguf, "model.gguf"),
        (WeightFormat::Onnx, "model.onnx"),
        (WeightFormat::OnnxGraph, "model.onnx"),
        (WeightFormat::Tokenizer, "tokenizer.json"),
    ];
    for (format, name) in formats {
        for (bytes, called) in &refused {
            let place = Place::with(name, format, bytes.clone());

            let failed = failure(place.download());

            let WeightFailure::WrongFormat {
                format: expected,
                reason,
                ..
            } = failed
            else {
                panic!("expected WrongFormat, got {failed:?}");
            };
            assert_eq!(expected, format);
            assert!(reason.contains(called), "{format}: {reason}");
            place.assert_nothing_is_kept();
        }
    }
}

#[test]
fn one_format_is_no_other_and_a_name_that_says_another_is_not_even_asked_for() {
    let sound = [
        (WeightFormat::Safetensors, fixtures::safetensors(100)),
        (WeightFormat::Gguf, fixtures::gguf()),
        (WeightFormat::Onnx, fixtures::onnx()),
        (
            WeightFormat::OnnxGraph,
            graph_with_tensors_in("model.onnx_data"),
        ),
        (
            WeightFormat::Tokenizer,
            br#"{"model":{"type":"BPE"}}"#.to_vec(),
        ),
    ];
    for (format, _) in &sound {
        for (actual, bytes) in &sound {
            let name = format!("model.{}", format.extension());
            let place = Place::with(&name, *format, bytes.clone());

            let outcome = place.download();

            assert_eq!(outcome.is_ok(), format == actual, "{outcome:?}");
        }
    }
    for name in [
        "model.pth",
        "model.ckpt",
        "ops.so",
        "model",
        "model.onnx.pt",
    ] {
        let place = Place::with(name, WeightFormat::Onnx, fixtures::onnx());

        let failed = failure(place.download());

        assert!(matches!(failed, WeightFailure::WrongFormat { .. }));
        assert!(place.host.requests().is_empty());
    }
}

#[test]
fn a_safetensors_file_accounts_for_all_of_its_bytes() {
    let with = |header: &str, data: usize| {
        let mut file = (header.len() as u64).to_le_bytes().to_vec();
        file.extend_from_slice(header.as_bytes());
        file.extend(vec![0; data]);
        file
    };
    let tensor = |from: usize, to: usize| {
        format!(
            r#"{{"dtype":"U8","shape":[{}],"data_offsets":[{from},{to}]}}"#,
            to - from
        )
    };
    let two = format!(
        r#"{{"a":{},"b":{},"__metadata__":{{"by":"us"}}}}"#,
        tensor(4, 8),
        tensor(0, 4)
    );
    let place = Place::with(NAME, WeightFormat::Safetensors, with(&two, 8));
    place.download().unwrap();

    for (header, data) in [
        (two.clone(), 9),
        (two, 7),
        (
            format!(r#"{{"a":{},"b":{}}}"#, tensor(0, 4), tensor(5, 8)),
            8,
        ),
        (
            format!(r#"{{"a":{},"b":{}}}"#, tensor(0, 4), tensor(3, 8)),
            8,
        ),
        (r#"{"a":{"file":"/etc/passwd"}}"#.to_owned(), 0),
        ("[]".to_owned(), 0),
        (r#"{"a":"#.to_owned(), 0),
    ] {
        let place = Place::with(NAME, WeightFormat::Safetensors, with(&header, data));
        let failed = failure(place.download());
        assert!(
            matches!(failed, WeightFailure::WrongFormat { .. }),
            "{header}: {failed:?}"
        );
    }
}

#[test]
fn a_tokenizer_is_one_json_object_with_a_model() {
    for file in [
        "{}",
        r#"{"model":"BPE"}"#,
        r#"["model"]"#,
        r#"{"model":{}} and more"#,
        "",
    ] {
        let bytes = file.as_bytes().to_vec();
        let place = Place::with("tokenizer.json", WeightFormat::Tokenizer, bytes);

        let failed = failure(place.download());

        assert!(
            matches!(failed, WeightFailure::WrongFormat { .. }),
            "{file}: {failed:?}"
        );
    }
}

/// A field of a Protocol Buffers message that holds `bytes`.
fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    let mut length = bytes.len();
    let mut field = if number < 16 {
        vec![number << 3 | 2]
    } else {
        vec![(number << 3 | 2) | 0x80, number >> 4]
    };
    while length >= 0x80 {
        field.push(length as u8 | 0x80);
        length >>= 7;
    }
    field.push(length as u8);
    field.extend_from_slice(bytes);
    field
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// An ONNX model with `graph` and one operator set, `domain`.
fn model(graph: &[u8], domain: &str) -> Vec<u8> {
    let operators = join(&[&field(1, domain.as_bytes()), &[0x10, 17]]);
    join(&[&[0x08, 8], &field(7, graph), &field(8, &operators)])
}

/// An ONNX model whose one tensor is in the file `elsewhere`.
fn graph_with_tensors_in(elsewhere: &str) -> Vec<u8> {
    let entry = |key: &str, value: &str| {
        let entry = [field(1, key.as_bytes()), field(2, value.as_bytes())];
        field(13, &entry.concat())
    };
    let tensor = [
        entry("location", elsewhere),
        entry("offset", "0"),
        entry("length", "4"),
        vec![0x70, 1],
    ];
    model(&field(5, &tensor.concat()), "")
}

fn onnx_outcome(bytes: Vec<u8>) -> Result<(), String> {
    onnx_outcome_as(WeightFormat::Onnx, bytes)
}

fn onnx_outcome_as(format: WeightFormat, bytes: Vec<u8>) -> Result<(), String> {
    let place = Place::with("model.onnx", format, bytes);
    match place.download() {
        Ok(()) => Ok(()),
        Err(WeightError::Failed(WeightFailure::WrongFormat { reason, .. })) => Err(reason),
        other => panic!("expected Ok or WrongFormat, got {other:?}"),
    }
}

#[test]
fn an_onnx_file_that_keeps_tensors_elsewhere_is_refused_wherever_it_says_so() {
    // data_location: EXTERNAL
    let marked = [0x70, 1];
    let location = field(
        13,
        &join(&[&field(1, b"location"), &field(2, b"../../secrets")]),
    );
    let inside = field(9, &[0; 300]);
    assert_eq!(onnx_outcome(model(&field(5, &inside), "")), Ok(()));

    for tensor in [
        &marked[..],
        &location,
        &join(&[&inside, &location, &marked]),
    ] {
        let in_attribute = |attribute: Vec<u8>| field(1, &field(5, &attribute));
        let nested = in_attribute(field(6, &field(5, tensor)));
        for (place, graph) in [
            ("an initializer", field(5, tensor)),
            ("a sparse one's values", field(15, &field(1, tensor))),
            ("an attribute", in_attribute(field(5, tensor))),
            ("an attribute's list", in_attribute(field(10, tensor))),
            (
                "an attribute's sparse tensor",
                in_attribute(field(22, &field(2, tensor))),
            ),
            ("a graph in a graph", nested),
        ] {
            let refused = onnx_outcome(model(&graph, "")).unwrap_err();
            assert!(refused.contains("another file"), "{place}: {refused}");
        }
        let sound = model(b"", "");
        let node = field(7, &field(5, &field(5, tensor)));
        for (place, more) in [
            ("a function", field(25, &node)),
            ("training", field(20, &field(1, &field(5, tensor)))),
        ] {
            let refused = onnx_outcome(join(&[&sound, &more])).unwrap_err();
            assert!(refused.contains("another file"), "{place}: {refused}");
        }
    }
}

/// A large Model has its tensors in a second file, which the manifest pins as
/// well. No other may be opened for it.
#[test]
fn an_onnx_graph_keeps_tensors_only_in_the_file_beside_it() {
    let outcome = |bytes| onnx_outcome_as(WeightFormat::OnnxGraph, bytes);
    assert_eq!(outcome(graph_with_tensors_in("model.onnx_data")), Ok(()));
    for elsewhere in [
        "other.onnx_data",
        "../model.onnx_data",
        "/etc/passwd",
        "model.onnx_data/..",
        "",
    ] {
        let refused = outcome(graph_with_tensors_in(elsewhere)).unwrap_err();
        assert!(refused.contains("another file"), "{elsewhere}: {refused}");
    }
    // A tensor that is elsewhere and doesn't say where.
    let lost = model(&field(5, &[0x70, 1]), "");
    assert!(outcome(lost).is_err());
    // It has to hold itself to the rest too.
    let custom = join(&[
        &graph_with_tensors_in("model.onnx_data"),
        &model(b"", "my.ops"),
    ]);
    assert!(outcome(custom).unwrap_err().contains("my.ops"));
}

/// Any numbers will do, but nothing that is known to hold code.
#[test]
fn the_tensors_of_an_onnx_graph_are_numbers() {
    let numbers = Place::with("model.onnx_data", WeightFormat::OnnxData, vec![7; 64]);
    numbers.download().unwrap();
    for other in [
        b"PK\x03\x04 archive/data.pkl".to_vec(),
        b"\x80\x02}q\x00.".to_vec(),
        b"\x7fELF\x02\x01\x01".to_vec(),
        Vec::new(),
    ] {
        let place = Place::with("model.onnx_data", WeightFormat::OnnxData, other);
        let failed = failure(place.download());
        assert!(
            matches!(failed, WeightFailure::WrongFormat { .. }),
            "{failed:?}"
        );
        place.assert_nothing_is_kept();
    }
}

#[test]
fn an_onnx_file_may_use_only_the_operators_onnx_runtime_brings() {
    for known in ["", "ai.onnx", "ai.onnx.ml", "com.microsoft"] {
        let node = field(1, &field(7, known.as_bytes()));
        assert_eq!(onnx_outcome(model(&node, known)), Ok(()), "{known}");
    }
    for custom in ["my.ops", "com.microsoft.extensions", "ai.onnx.contrib"] {
        let node = field(1, &field(7, custom.as_bytes()));
        for (place, bytes) in [
            ("the model", model(b"", custom)),
            ("a Node", model(&node, "")),
            (
                "a function",
                join(&[
                    &model(b"", ""),
                    &field(25, &field(9, &field(1, custom.as_bytes()))),
                ]),
            ),
        ] {
            let refused = onnx_outcome(bytes).unwrap_err();
            assert!(refused.contains(custom), "{place}: {refused}");
        }
    }
}

/// ONNX Runtime's `EPContext` can name a file that holds a Model compiled for
/// one device. One that holds it itself is no weights either.
#[test]
fn an_onnx_file_that_wraps_a_compiled_model_is_refused() {
    let microsoft = field(7, b"com.microsoft");
    let compiled = field(1, &join(&[&field(4, b"EPContext"), &microsoft]));
    let other = field(1, &join(&[&field(4, b"QLinearA"), &microsoft]));
    assert_eq!(onnx_outcome(model(&other, "com.microsoft")), Ok(()));
    let nested = field(1, &field(5, &field(6, &compiled)));
    let function = field(25, &field(7, &field(4, b"EPContext")));
    for (place, bytes) in [
        ("the graph", model(&compiled, "com.microsoft")),
        ("a graph in a graph", model(&nested, "com.microsoft")),
        (
            "a function",
            join(&[&model(b"", "com.microsoft"), &function]),
        ),
    ] {
        let refused = onnx_outcome(bytes).unwrap_err();
        assert!(refused.contains("EPContext"), "{place}: {refused}");
    }
}

#[test]
fn a_malformed_onnx_file_is_refused() {
    let mut deep = Vec::new();
    for _ in 0..200 {
        deep = field(1, &field(5, &field(6, &deep)));
    }
    for bytes in [
        // No model, no operator set, and no graph.
        field(2, b"producer"),
        field(7, b""),
        field(8, &field(1, b"")),
        // A length past the end, a number that never ends, and a group.
        vec![0x3a, 100, 0],
        vec![0xff; 40],
        vec![0x3b, 0x3c],
        // The graph as a number.
        vec![0x38, 1],
        model(&deep, ""),
    ] {
        assert!(onnx_outcome(bytes.clone()).is_err(), "{bytes:?}");
    }
}

/// YuNet is a real Model's file, exported by PyTorch.
#[test]
fn a_real_onnx_file_is_taken() {
    let yunet = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/yunet/face_detection_yunet_2026may.onnx");

    assert_eq!(onnx_outcome(std::fs::read(yunet).unwrap()), Ok(()));
}

/// A disk with only so many bytes free.
struct SmallDisk {
    free: AtomicU64,
    /// Whether it says so when asked, or only once it is full.
    honest: bool,
}

impl SmallDisk {
    fn with(free: u64) -> SmallDisk {
        SmallDisk {
            free: AtomicU64::new(free),
            honest: true,
        }
    }
}

impl Disk for SmallDisk {
    fn available(&self, _: &Path) -> io::Result<u64> {
        let free = self.free.load(Ordering::SeqCst);
        Ok(if self.honest || free == 0 {
            free
        } else {
            u64::MAX
        })
    }

    fn append(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        let free = self.free.load(Ordering::SeqCst);
        let fits = bytes.len().min(free as usize);
        io::Write::write_all(file, &bytes[..fits])?;
        self.free.store(free - fits as u64, Ordering::SeqCst);
        if fits < bytes.len() {
            return Err(io::ErrorKind::StorageFull.into());
        }
        Ok(())
    }
}

#[test]
fn a_disk_without_room_is_noticed_before_anything_is_asked_for() {
    let place = Place::sound();
    let size = place.manifest().size();
    let full = place.store().on_disk(Arc::new(SmallDisk::with(size - 1)));

    let failed = failure(full.download(place.manifest(), &mut on));

    let no_space = WeightFailure::NoSpace {
        needed: size,
        available: size - 1,
    };
    assert_eq!(failed, no_space);
    assert!(place.host.requests().is_empty());

    // What is there already needs no room.
    place.begin(1000);
    let enough = SmallDisk::with(size - 1000);
    let store = place.store().on_disk(Arc::new(enough));
    store.download(place.manifest(), &mut on).unwrap();
    place.assert_complete();
}

/// The real disk is asked too, about a file no disk holds.
#[test]
fn this_machines_disk_says_how_much_room_it_has() {
    let mut place = Place::sound();
    place.manifests[0].files[0].size = 1 << 60;

    let failed = failure(place.download());

    let WeightFailure::NoSpace { needed, available } = failed else {
        panic!("expected NoSpace, got {failed:?}");
    };
    assert_eq!(needed, 1 << 60);
    assert!((1..needed).contains(&available), "{available}");
}

#[test]
fn a_disk_that_fills_up_keeps_what_there_is() {
    let place = Place::sound();
    let size = place.manifest().size();
    let disk = SmallDisk {
        free: AtomicU64::new(size / 2),
        honest: false,
    };
    let store = place.store().on_disk(Arc::new(disk));

    let failed = failure(store.download(place.manifest(), &mut on));

    let WeightFailure::NoSpace {
        needed,
        available: 0,
    } = failed
    else {
        panic!("expected NoSpace, got {failed:?}");
    };
    assert!((size / 2..size).contains(&needed), "{needed}");
    assert_eq!(place.partial(), size / 2);

    place.download().unwrap();

    place.assert_complete();
    let carried_on = Some(format!("bytes={}-", size / 2));
    assert_eq!(place.ranges().last().unwrap(), &carried_on);
}

#[test]
fn two_engines_that_need_a_file_at_once_share_one_download() {
    let place = Place::sound();
    place
        .host
        .script("", [Fault::Pause(SIZE / 2, Duration::from_millis(500))]);

    std::thread::scope(|scope| {
        let first = scope.spawn(|| place.download());
        until(|| place.partial() > 0);
        let listed = place.store().status(place.manifest());
        assert!(
            matches!(listed.state, ModelState::Downloading { received, .. } if received > 0),
            "{listed:?}"
        );
        let mut heard = Vec::new();
        let mut watch = |progress: WeightProgress| {
            heard.push(progress.done);
            ControlFlow::Continue(())
        };
        place
            .store()
            .download(place.manifest(), &mut watch)
            .unwrap();
        first.join().unwrap().unwrap();
        assert!(heard[0] > 0 && heard.is_sorted(), "{heard:?}");
    });

    place.assert_complete();
    assert_eq!(place.ranges(), [None], "one request for both");
}

#[test]
fn a_waiter_can_give_up_without_stopping_the_download() {
    let place = Place::sound();
    place
        .host
        .script("", [Fault::Pause(SIZE / 2, Duration::from_secs(1))]);

    std::thread::scope(|scope| {
        let first = scope.spawn(|| place.download());
        until(|| place.partial() > 0);
        let began = Instant::now();
        let store = place.store();
        let waited = store.download(place.manifest(), &mut |_| ControlFlow::Break(()));
        assert_eq!(waited, Err(WeightError::Cancelled));
        assert!(began.elapsed() < Duration::from_millis(900));
        first.join().unwrap().unwrap();
    });

    place.assert_complete();
    assert_eq!(place.ranges(), [None]);
}

#[test]
fn a_waiter_carries_on_when_whoever_began_gives_up() {
    let place = Place::sound();
    place
        .host
        .script("", [Fault::Pause(SIZE / 2, Duration::from_secs(60))]);
    let cancel = CancelSignal::default();
    let waiting = AtomicU64::new(0);

    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            place.store().download(place.manifest(), &mut |_| {
                if cancel.is_cancelled() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
        });
        until(|| place.partial() == SIZE as u64 / 2);
        let second = scope.spawn(|| {
            place.store().download(place.manifest(), &mut |_| {
                waiting.fetch_add(1, Ordering::SeqCst);
                ControlFlow::Continue(())
            })
        });
        until(|| waiting.load(Ordering::SeqCst) > 1);
        cancel.cancel();
        assert_eq!(first.join().unwrap(), Err(WeightError::Cancelled));
        second.join().unwrap().unwrap();
    });

    place.assert_complete();
    let carried_on = Some(format!("bytes={}-", SIZE / 2));
    assert_eq!(place.ranges(), [None, carried_on], "no byte came twice");
}

#[test]
fn a_sound_model_is_verified_and_a_damaged_one_deleted() {
    let place = Place::sound();
    let store = place.store();
    let missing = store.verify(place.manifest(), &mut on);
    assert!(matches!(missing, Err(WeightError::NotDownloaded { .. })));
    place.download().unwrap();
    let mut heard = Vec::new();
    let mut watch = |progress: WeightProgress| {
        heard.push(progress);
        ControlFlow::Continue(())
    };
    assert_eq!(store.verify(place.manifest(), &mut watch), Ok(()));
    let total = place.manifest().size();
    assert_eq!(heard[0], WeightProgress { done: 0, total });
    place.assert_complete();

    let cancelled = store.verify(place.manifest(), &mut |_| ControlFlow::Break(()));
    assert_eq!(cancelled, Err(WeightError::Cancelled));
    place.assert_complete();

    for spoil in [
        |bytes: &mut Vec<u8>| bytes[1000] ^= 1,
        |bytes: &mut Vec<u8>| bytes.truncate(1000),
    ] {
        place.download().unwrap();
        let mut bytes = std::fs::read(place.complete()).unwrap();
        spoil(&mut bytes);
        overwrite(&place.complete(), &bytes);

        let failed = failure(store.verify(place.manifest(), &mut on));

        let actual = manifest(NAME, WeightFormat::Safetensors, &bytes).files[0].sha256;
        let mismatch = WeightFailure::HashMismatch {
            file: NAME.to_owned(),
            expected: place.manifest().files[0].sha256,
            actual,
        };
        assert_eq!(failed, mismatch);
        place.assert_nothing_is_kept();
    }
}

/// Changes a read-only file, as a failing disk or a determined user might.
fn overwrite(path: &Path, bytes: &[u8]) {
    let mut permissions = path.metadata().unwrap().permissions();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o644);
    #[cfg(windows)]
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "it is about Unix, where this makes a file writable for all"
    )]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn a_file_that_was_cut_short_is_downloaded_again() {
    let place = Place::sound();
    place.download().unwrap();
    overwrite(&place.complete(), b"short");
    let missing = place
        .store()
        .open(place.manifest(), &CancelSignal::default());
    assert!(matches!(missing, Err(WeightError::NotDownloaded { .. })));

    place.download().unwrap();

    place.assert_complete();
}

#[test]
fn a_model_in_use_is_neither_deleted_nor_verified_by_any_engine() {
    let place = Place::sound();
    place.download().unwrap();
    let cancel = CancelSignal::default();
    let first = place.store().open(place.manifest(), &cancel).unwrap();
    let second = place.store().open(place.manifest(), &cancel).unwrap();
    let other = place.store();

    drop(first);
    assert!(other.status(place.manifest()).in_use);
    assert_eq!(other.delete(place.manifest()), Err(WeightError::InUse));
    let verified = other.verify(place.manifest(), &mut on);
    assert_eq!(verified, Err(WeightError::InUse));
    assert_eq!(
        std::fs::read(second.path(NAME)).unwrap(),
        fixtures::safetensors(SIZE)
    );

    drop(second);
    assert!(!other.status(place.manifest()).in_use);
    other.delete(place.manifest()).unwrap();
    place.assert_nothing_is_kept();
    other.delete(place.manifest()).unwrap();
    let missing = place.store().open(place.manifest(), &cancel);
    let missing = missing.err().expect("it is gone").to_string();
    assert!(
        missing.contains("studio-app models pull test/"),
        "{missing}"
    );
}

#[test]
fn a_job_waits_for_a_verification_to_end() {
    let place = Place::sound();
    place.download().unwrap();
    let (verifying, opened) = (AtomicU64::new(0), AtomicU64::new(0));

    std::thread::scope(|scope| {
        scope.spawn(|| {
            let store = place.store();
            let watch = &mut |_| {
                verifying.store(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(200));
                assert_eq!(opened.load(Ordering::SeqCst), 0);
                ControlFlow::Continue(())
            };
            store.verify(place.manifest(), watch).unwrap();
        });
        until(|| verifying.load(Ordering::SeqCst) == 1);
        let cancelled = CancelSignal::default();
        cancelled.cancel();
        let given_up = place.store().open(place.manifest(), &cancelled);
        assert!(matches!(given_up, Err(WeightError::Cancelled)));
        let lease = place
            .store()
            .open(place.manifest(), &CancelSignal::default());
        opened.store(1, Ordering::SeqCst);
        lease.unwrap();
    });
}

#[test]
fn what_is_being_downloaded_is_not_deleted_and_what_is_left_of_it_is() {
    let place = Place::sound();
    place
        .host
        .script("", [Fault::Pause(1000, Duration::from_millis(800))]);
    std::thread::scope(|scope| {
        let download = scope.spawn(|| place.download());
        until(|| place.partial() > 0);
        assert_eq!(
            place.store().delete(place.manifest()),
            Err(WeightError::Busy)
        );
        download.join().unwrap().unwrap();
    });
    place.store().delete(place.manifest()).unwrap();

    place.begin(1000);
    place.store().delete(place.manifest()).unwrap();
    place.assert_nothing_is_kept();
}

#[test]
fn a_file_two_models_share_is_downloaded_once_and_goes_with_the_last() {
    let (shared, own) = (fixtures::safetensors(5000), fixtures::gguf());
    let mut one = manifest("shared.safetensors", WeightFormat::Safetensors, &shared);
    let mut two = one.clone();
    let more = manifest("own.gguf", WeightFormat::Gguf, &own);
    one.endpoint = EndpointId("test/one".to_owned());
    two.endpoint = EndpointId("test/two".to_owned());
    two.files.extend(more.files);
    let place = Place::serving(
        vec![one.clone(), two.clone()],
        vec![shared.clone(), shared, own],
    );
    let store = place.store();
    store.download(&one, &mut on).unwrap();
    let half = store.status(&two);
    assert_eq!(
        (half.state, half.disk_use),
        (ModelState::NotDownloaded, one.size())
    );

    store.download(&two, &mut on).unwrap();

    assert_eq!(place.host.requests().len(), 2);
    let lease = store.open(&one, &CancelSignal::default()).unwrap();
    assert!(
        !store.status(&two).in_use,
        "deleting it leaves the shared file"
    );
    store.delete(&two).unwrap();
    drop(lease);
    assert_eq!(store.status(&one).state, ModelState::Downloaded);
    assert_eq!(store.status(&two).state, ModelState::NotDownloaded);
    store.delete(&one).unwrap();
    assert_eq!(store.status(&two).disk_use, 0);
}

/// Until a Model is complete, deleting another takes the files they share, even
/// while the rest of it is on its way.
#[test]
fn a_shared_file_deleted_during_a_download_is_downloaded_again() {
    let (shared, own) = (fixtures::safetensors(5000), fixtures::gguf());
    let mut one = manifest("shared.safetensors", WeightFormat::Safetensors, &shared);
    let mut two = one.clone();
    let more = manifest("own.gguf", WeightFormat::Gguf, &own);
    one.endpoint = EndpointId("test/one".to_owned());
    two.endpoint = EndpointId("test/two".to_owned());
    two.files.extend(more.files);
    // What was deleted frees nothing on the second disk.
    for (free, fits) in [(u64::MAX, true), (two.size(), false)] {
        let place = Place::serving(
            vec![one.clone(), two.clone()],
            vec![shared.clone(), shared.clone(), own.clone()],
        );
        let store = place.store().on_disk(Arc::new(SmallDisk::with(free)));
        store.download(&one, &mut on).unwrap();
        let pause = Fault::Pause(10, Duration::from_millis(300));
        place.host.script("own.gguf", [pause]);
        let mut calls = 0;

        let outcome = store.download(&two, &mut |_| {
            calls += 1;
            if calls == 2 {
                assert!(place.partial() < own.len() as u64, "between the two files");
                place.store().delete(&one).unwrap();
            }
            ControlFlow::Continue(())
        });

        let requests = place.host.requests();
        if fits {
            assert_eq!(outcome, Ok(()));
            assert_eq!(store.status(&two).state, ModelState::Downloaded);
            assert_eq!(requests.len(), 3, "the shared file twice");
        } else {
            let no_space = WeightFailure::NoSpace {
                needed: one.size(),
                available: 0,
            };
            assert_eq!(failure(outcome), no_space);
            assert_eq!(requests.len(), 2);
        }
    }
}

#[test]
fn a_licence_is_accepted_once_for_each_file_and_wording() {
    let mut place = Place::sound();
    let terms = Licence {
        id: "research-only".to_owned(),
        name: "Research Only".to_owned(),
        url: "https://licences.example/1".to_owned(),
        permissive: false,
    };
    place.manifests[0].files[0].licence = terms.clone();
    let refused = Err(WeightError::LicenceNotAccepted {
        licences: vec![terms.clone()],
    });
    assert_eq!(place.download(), refused);
    assert!(place.host.requests().is_empty());
    let asked = place.store().status(place.manifest()).licences_to_accept;
    assert_eq!(asked, [terms]);

    place.store().accept_licences(place.manifest()).unwrap();

    place.download().unwrap();
    place.store().delete(place.manifest()).unwrap();
    let asked = place.store().status(place.manifest()).licences_to_accept;
    assert_eq!(asked, [], "it is remembered");
    place.download().unwrap();

    let file = place.manifest().files[0].clone();
    for change in [
        |file: &mut WeightFile| file.licence.id = "research-only-2".to_owned(),
        |file: &mut WeightFile| file.licence.url = "https://licences.example/2".to_owned(),
        |file: &mut WeightFile| file.sha256 = WeightHash::new([1; 32]),
    ] {
        let mut changed = file.clone();
        change(&mut changed);
        place.manifests[0].files[0] = changed;
        let refused = place.download();
        assert!(
            matches!(refused, Err(WeightError::LicenceNotAccepted { .. })),
            "{refused:?}"
        );
    }
}

#[test]
fn licences_accepted_at_once_are_all_remembered_and_a_broken_record_is_not_overwritten() {
    let mut place = Place::sound();
    let first = place.manifests[0].clone();
    place.manifests = (0..8)
        .map(|n| {
            let mut manifest = first.clone();
            manifest.files[0].licence.permissive = false;
            manifest.files[0].sha256 = WeightHash::new([n; 32]);
            manifest
        })
        .collect();

    std::thread::scope(|scope| {
        for manifest in &place.manifests {
            scope.spawn(|| place.store().accept_licences(manifest).unwrap());
        }
    });

    for manifest in &place.manifests {
        assert_eq!(place.store().status(manifest).licences_to_accept, []);
    }
    let record = place.dir.path().join("licences.json");
    std::fs::write(&record, "nonsense").unwrap();
    let status = place.store().status(place.manifest());
    assert_eq!(status.licences_to_accept.len(), 1);
    let Some(WeightFailure::Store { reason }) = status.last_failure else {
        panic!("expected Store, got {status:?}");
    };
    assert!(reason.contains("licences.json"), "{reason}");
    assert!(place.store().accept_licences(place.manifest()).is_err());
    assert_eq!(std::fs::read(&record).unwrap(), b"nonsense");
}

#[test]
fn a_redirect_to_another_host_is_followed_over_https_and_its_url_never_told() {
    const SIGNATURE: &str = "not-a-real-signature-5d1e";
    let bytes = fixtures::safetensors(SIZE);
    let weights = manifest(NAME, WeightFormat::Safetensors, &bytes);
    let cdn = format!("https://cdn.example/blob?sig={SIGNATURE}");
    let source = weights.files[0].source.clone();
    let place = Place {
        dir: tempfile::tempdir().unwrap(),
        host: Loopback::replay([fixtures::serving([
            (source, bytes.clone()),
            (cdn.clone(), bytes),
        ])]),
        manifests: vec![weights],
    };
    let mut said = String::new();
    let to_cdn = || Fault::redirect(&cdn);
    let quoting = Fault::Answer(Reply {
        status: 403,
        headers: Default::default(),
        body: Some(Body::Text(cdn.clone())),
    });
    let insecure = Fault::redirect(&cdn.replace("https", "http"));
    place.host.script("cdn.example", [quoting]);
    for fault in [to_cdn(), insecure] {
        place.host.script("weights.example", [fault]);
        let failed = failure(place.download());
        said += &format!("{failed} {failed:?}");
    }
    place.host.script("cdn.example", [Fault::Truncate(1000)]);
    place.host.script("weights.example", [to_cdn(), to_cdn()]);

    place.download().unwrap();

    place.assert_complete();
    let requests = place.host.requests();
    let last = requests.last().unwrap();
    assert_eq!(last.url.as_str(), cdn);
    assert_eq!(last.header("range"), Some("bytes=1000-"));
    assert!(
        requests
            .iter()
            .all(|request| request.key_header().is_none())
    );
    assert!(said.contains("cdn.example"), "{said}");
    assert!(!said.contains(SIGNATURE), "{said}");
}

#[test]
fn a_job_may_download_only_the_very_files_the_user_agreed_to_until_they_are_deleted() {
    let place = Place::sound();
    let store = place.store();
    let manifest = place.manifest();
    let asks = |manifest: &WeightManifest| place.store().consent_gap(manifest).download;
    assert!(asks(manifest));
    assert!(!place.dir.path().join("licences.json").exists());

    store.agree_to_download(manifest).unwrap();

    assert!(!asks(manifest), "every engine of this user knows");
    let changed = |change: fn(&mut WeightFile)| {
        let mut other = manifest.clone();
        change(&mut other.files[0]);
        other
    };
    assert!(asks(
        &changed(|file| file.sha256 = WeightHash::new([7; 32]))
    ));
    assert!(asks(&changed(|file| file.licence.id = "other".to_owned())));
    assert!(asks(&changed(
        |file| file.output_rights = OutputRights::NonCommercial
    )));
    assert!(!asks(&changed(|file| file.name = "renamed".to_owned())));

    store.download(manifest, &mut on).unwrap();
    assert!(store.is_downloaded(manifest));
    assert!(!asks(manifest), "a damaged file may be fetched again");
    store.delete(manifest).unwrap();
    assert!(!place.store().is_downloaded(manifest));
    assert!(asks(manifest), "the user is rid of it");
}

#[test]
fn agreeing_to_a_download_accepts_no_licence_and_neither_is_forgotten_for_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let licences_file = dir.path().join("licences.json");
    let store = Store::new(
        StoreConfig {
            dir: dir.path().join("models"),
            licences_file: licences_file.clone(),
            jobs_download: true,
        },
        fixtures::manifests(),
        &ProvidersConfig::default(),
    );
    let mut manifests = store.manifests().iter();
    let manifest = manifests
        .find(|manifest| manifest.endpoint.0 == fixtures::RESTRICTED)
        .unwrap();
    let licence = manifest.files[0].licence.clone();
    let gap = |download, licences: &[Licence]| ConsentGap {
        download,
        licences: licences.to_vec(),
    };
    let both = gap(true, std::slice::from_ref(&licence));
    assert_eq!(store.consent_gap(manifest), both);

    store.accept_licences(manifest).unwrap();
    assert_eq!(store.consent_gap(manifest), gap(true, &[]));

    // As it was written before downloads were agreed to.
    let text = std::fs::read_to_string(&licences_file).unwrap();
    let mut record: serde_json::Value = serde_json::from_str(&text).unwrap();
    record.as_object_mut().unwrap().remove("downloads");
    std::fs::write(&licences_file, record.to_string()).unwrap();
    assert_eq!(store.consent_gap(manifest), gap(true, &[]));

    store.agree_to_download(manifest).unwrap();
    assert!(store.consent_gap(manifest).is_closed());
    store.delete(manifest).unwrap();
    assert_eq!(store.consent_gap(manifest), gap(true, &[]));

    std::fs::write(&licences_file, "?").unwrap();
    assert_eq!(store.consent_gap(manifest), both, "nothing is assumed");
}

/// ONNX Runtime looks for the tensors there, and nobody would notice before the
/// whole build was downloaded.
#[test]
fn a_graph_without_its_tensors_has_them_beside_it_in_the_catalog() {
    for manifest in studio_ml::weights::catalog() {
        let named = |format: WeightFormat| {
            let files = manifest.files.iter();
            let names = files.filter(move |file| file.format == format);
            names.map(|file| file.name.clone())
        };
        let graphs = named(WeightFormat::OnnxGraph);
        let needed: BTreeSet<_> = graphs.map(|name| format!("{name}_data")).collect();
        let there: BTreeSet<_> = named(WeightFormat::OnnxData).collect();
        assert_eq!(there, needed, "{}", manifest.endpoint);
    }
}
