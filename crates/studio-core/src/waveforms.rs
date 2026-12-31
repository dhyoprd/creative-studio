//! Waveforms: the lowest and highest values of any sound in a project, for a
//! client to draw without decoding media. One is worked out once for each
//! blob, in the background, and kept in the per-user cache, which can be
//! deleted at any time.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::Event;
use crate::asset::{Asset, AssetId};
use crate::blobs::{BlobHash, BlobStore};
use crate::error::Error;
use crate::events::EventBus;
use crate::media::{
    MediaError, MediaReader, MediaSpec, SoundFormat, SoundLayout, VideoSound, VideoSpec,
};
use crate::model::ProjectId;
use crate::time::Rational;

mod file;

use file::{WaveformFile, WaveformWriter};

/// The samples of each channel that are read at a time.
const BLOCK: usize = 8192;
/// The most points a reply has.
pub(crate) const MOST_POINTS: u32 = 10_000;

/// How a sound looks over some stretch of time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Waveform {
    /// For each channel, the lowest and highest value in each point, in order.
    /// Full scale is from -1 to 1. A mono sound has one channel and any other
    /// two, more being mixed down as they are to be heard. There is silence
    /// past the end.
    pub channels: Vec<Vec<[f32; 2]>>,
}

/// The part of a sound that is asked about.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stretch {
    from: Rational,
    to: Rational,
    points: u32,
}

impl Stretch {
    /// From `from` to `to` seconds, in so many `points`.
    pub(crate) fn new(from: Rational, to: Rational, points: u32) -> Result<Stretch, Error> {
        let refused = |reason: String| Err(Error::InvalidArgument { reason });
        if from < Rational::ZERO || to <= from {
            return refused(format!(
                "a waveform goes from 0 or later to later than that, not from {from} to {to}"
            ));
        }
        if !(1..=MOST_POINTS).contains(&points) {
            return refused(format!(
                "a waveform has from 1 to {MOST_POINTS} points, not {points}"
            ));
        }
        Ok(Stretch { from, to, points })
    }
}

/// Why a sound has no waveform.
#[derive(Debug, Clone, PartialEq)]
enum Missing {
    /// There is no sound.
    Silent,
    /// There is one, but it can't be read.
    Unreadable(String),
}

impl Missing {
    fn of(self, asset: AssetId) -> Error {
        match self {
            Missing::Silent => Error::AssetIsSilent { asset },
            Missing::Unreadable(reason) => Error::SoundUnreadable { asset, reason },
        }
    }
}

/// Answers what sounds look like, and works that out for those it doesn't
/// know yet, one after another.
pub(crate) struct Waveforms {
    shared: Arc<Shared>,
}

struct Shared {
    /// Where they are kept: `waveforms` in the per-user cache.
    dir: PathBuf,
    reader: Arc<dyn MediaReader>,
    events: EventBus,
    work: Mutex<Work>,
    /// Told whenever `work.current` changes.
    moved_on: Condvar,
}

#[derive(Default)]
struct Work {
    waiting: VecDeque<Wanted>,
    current: Option<Current>,
    /// Whether a thread is at it.
    is_at_work: bool,
    /// Those that can't be made, which nobody tries again in this session.
    failed: HashMap<BlobHash, Missing>,
}

/// A waveform that a client asked for.
#[derive(Clone, PartialEq)]
struct Wanted {
    project: ProjectId,
    asset: AssetId,
    blob: BlobHash,
    /// The blob in the project's bundle.
    file: PathBuf,
    layout: SoundLayout,
}

struct Current {
    wanted: Wanted,
    /// Set once its project closes.
    cancelled: Arc<AtomicBool>,
}

impl Waveforms {
    pub(crate) fn new(
        cache_dir: &Path,
        reader: Arc<dyn MediaReader>,
        events: EventBus,
    ) -> Waveforms {
        Waveforms {
            shared: Arc::new(Shared {
                dir: cache_dir.join("waveforms"),
                reader,
                events,
                work: Mutex::default(),
                moved_on: Condvar::new(),
            }),
        }
    }

    /// The waveform of `asset`, whose blob is in `blobs`, over a `stretch`.
    /// `None` if nobody knows it yet: then it is being worked out, and
    /// [`Event::WaveformReady`] follows once this can answer.
    pub(crate) fn of(
        &self,
        project: ProjectId,
        asset: &Asset,
        blobs: &BlobStore,
        stretch: Stretch,
    ) -> Result<Option<Waveform>, Error> {
        if let Some(missing) = known_missing(&asset.spec) {
            return Err(missing.of(asset.id));
        }
        // Before the file, so that one made in between is found.
        let failed = self.shared.work().failed.get(&asset.blob).cloned();
        if let Some(missing) = failed {
            return Err(missing.of(asset.id));
        }
        match WaveformFile::open(&self.shared.path(&asset.blob)) {
            Ok(Some(mut file)) => match file.read(stretch.from, stretch.to, stretch.points) {
                Ok(channels) => return Ok(Some(Waveform { channels })),
                Err(error) => tracing::warn!(%error, "cannot read a waveform; making it again"),
            },
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, "cannot open a waveform; making it again"),
        }
        self.want(Wanted {
            project,
            asset: asset.id,
            blob: asset.blob,
            file: blobs.path(&asset.blob),
            layout: match asset.spec.sound() {
                Some(sound) if sound.channels == 1 => SoundLayout::Mono,
                // One that nobody has measured yet may be anything.
                _ => SoundLayout::Stereo,
            },
        })?;
        Ok(None)
    }

    fn want(&self, wanted: Wanted) -> Result<(), Error> {
        let mut work = self.shared.work();
        let is_current = work.current.as_ref().is_some_and(|c| c.wanted == wanted);
        if is_current || work.waiting.contains(&wanted) {
            return Ok(());
        }
        work.waiting.push_back(wanted);
        if work.is_at_work {
            return Ok(());
        }
        let shared = self.shared.clone();
        let started = std::thread::Builder::new()
            .name("studio-waveforms".to_owned())
            .spawn(move || shared.work_it_out());
        match started {
            Ok(_) => {
                work.is_at_work = true;
                Ok(())
            }
            Err(error) => {
                work.waiting.clear();
                Err(Error::Internal {
                    message: format!("cannot start working out the waveform: {error}"),
                })
            }
        }
    }

    /// Forgets what `project` waits for, and returns once none of its files is
    /// read any more.
    pub(crate) fn close_project(&self, project: ProjectId) {
        let mut work = self.shared.work();
        work.waiting.retain(|wanted| wanted.project != project);
        let is_its = |work: &mut Work| {
            let current = work.current.as_ref();
            current.is_some_and(|current| current.wanted.project == project)
        };
        if let Some(current) = work.current.as_ref()
            && current.wanted.project == project
        {
            current.cancelled.store(true, Ordering::Relaxed);
        }
        let done = self.shared.moved_on.wait_while(work, is_its);
        drop(done.unwrap_or_else(|e| e.into_inner()));
    }
}

/// Why media that is known to have no sound that can be read has none.
fn known_missing(spec: &MediaSpec) -> Option<Missing> {
    match spec {
        MediaSpec::Image(_) => Some(Missing::Silent),
        MediaSpec::Video(VideoSpec {
            sound: Some(VideoSound::Silent { note }),
            ..
        }) => Some(match note {
            Some(note) => Missing::Unreadable(note.clone()),
            None => Missing::Silent,
        }),
        MediaSpec::Audio(_) | MediaSpec::Video(_) => None,
    }
}

impl Shared {
    fn work(&self) -> MutexGuard<'_, Work> {
        // Every update leaves it whole, so no panic can leave it half-changed.
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn path(&self, blob: &BlobHash) -> PathBuf {
        let hex = blob.to_hex();
        self.dir.join(&hex[..2]).join(format!("{hex}.wave"))
    }

    /// Makes one after another until nobody wants any.
    fn work_it_out(&self) {
        loop {
            let cancelled = Arc::new(AtomicBool::new(false));
            let wanted = {
                let mut work = self.work();
                let Some(wanted) = work.waiting.pop_front() else {
                    work.is_at_work = false;
                    return;
                };
                work.current = Some(Current {
                    wanted: wanted.clone(),
                    cancelled: cancelled.clone(),
                });
                wanted
            };
            let make = || self.make(&wanted, &cancelled);
            let made = panic::catch_unwind(AssertUnwindSafe(make));
            let made = made.unwrap_or_else(|_| {
                let why = "reading it failed unexpectedly".to_owned();
                Err(Some(Missing::Unreadable(why)))
            });
            let is_over = !matches!(made, Err(None));
            let mut work = self.work();
            work.current = None;
            if let Err(Some(missing)) = made {
                work.failed.insert(wanted.blob, missing);
            }
            drop(work);
            self.moved_on.notify_all();
            if is_over {
                self.events.publish(&Event::WaveformReady {
                    project: wanted.project,
                    asset: wanted.asset,
                });
            }
        }
    }

    /// Makes the waveform that is `wanted`, unless another project's asked for
    /// it before. An error says why there is none, or without a reason that it
    /// was `cancelled`.
    fn make(&self, wanted: &Wanted, cancelled: &AtomicBool) -> Result<(), Option<Missing>> {
        let path = self.path(&wanted.blob);
        if matches!(WaveformFile::open(&path), Ok(Some(_))) {
            return Ok(());
        }
        let unreadable = |error: MediaError| match error {
            MediaError::NoSound => Some(Missing::Silent),
            error => Some(Missing::Unreadable(error.to_string())),
        };
        let unwritable = |error: io::Error| {
            let why = format!("its waveform can't be kept: {error}");
            Some(Missing::Unreadable(why))
        };
        let format = SoundFormat {
            sample_rate: file::RATE,
            layout: wanted.layout,
        };
        let sound = self.reader.open_sound(&wanted.file, format);
        let mut sound = sound.map_err(unreadable)?;
        let channels = format.layout.channels();
        let mut writer = WaveformWriter::new(&path, channels).map_err(unwritable)?;
        let mut block = vec![0.0; BLOCK * channels];
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(None);
            }
            let count = sound.read(&mut block).map_err(unreadable)?;
            if count == 0 {
                break;
            }
            writer.add(&block[..count * channels]).map_err(unwritable)?;
        }
        writer.finish().map_err(unwritable)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use super::*;
    use crate::media::{AudioSpec, FrameRequest, FrameStream, SampleStream};

    /// Reads sounds that give a block for each word on a channel, so that a
    /// test says how far they get.
    struct Paced {
        opened: Mutex<Sender<PathBuf>>,
        blocks: Arc<Mutex<Receiver<()>>>,
    }

    struct PacedSound(Arc<Mutex<Receiver<()>>>);

    impl MediaReader for Paced {
        fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
            unimplemented!("nothing is imported")
        }

        fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
            unimplemented!("a waveform has no frames")
        }

        fn open_sound(
            &self,
            file: &Path,
            _: SoundFormat,
        ) -> Result<Box<dyn SampleStream>, MediaError> {
            self.opened.lock().unwrap().send(file.to_owned()).unwrap();
            Ok(Box::new(PacedSound(self.blocks.clone())))
        }
    }

    impl SampleStream for PacedSound {
        fn format(&self) -> SoundFormat {
            SoundFormat::PROJECT
        }

        fn seek(&mut self, _: u64) -> Result<(), MediaError> {
            unimplemented!("a waveform is of all of it")
        }

        fn read(&mut self, samples: &mut [f32]) -> Result<usize, MediaError> {
            samples.fill(0.5);
            // No more words means the end.
            Ok(self.0.lock().unwrap().recv().map_or(0, |()| samples.len()))
        }
    }

    fn asset(id: u64) -> Asset {
        Asset {
            id: AssetId(id),
            name: "song.opus".to_owned(),
            user_media: false,
            blob: BlobHash::of(&id.to_le_bytes()),
            spec: MediaSpec::Audio(AudioSpec {
                codec: "opus".to_owned(),
                sample_rate: 48_000,
                channels: 1,
                duration: Rational::whole(1),
            }),
        }
    }

    #[test]
    fn a_project_that_closes_waits_for_no_waveform_and_others_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let blobs = |name: &str| BlobStore::new(dir.path().join(name));
        let (mine, yours) = (blobs("mine"), blobs("yours"));
        let ((opened, hears_opened), (paces, blocks)) = (mpsc::channel(), mpsc::channel());
        let reader = Paced {
            opened: Mutex::new(opened),
            blocks: Arc::new(Mutex::new(blocks)),
        };
        let events = EventBus::default();
        let heard = events.subscribe();
        let waveforms = Waveforms::new(&dir.path().join("cache"), Arc::new(reader), events);
        let stretch = Stretch::new(Rational::ZERO, Rational::whole(1), 1).unwrap();
        let ask = |project, id, blobs: &BlobStore| {
            let answer = waveforms.of(ProjectId(project), &asset(id), blobs, stretch);
            answer.unwrap()
        };

        // Asking again changes nothing.
        for id in [1, 1, 2] {
            assert_eq!(ask(1, id, &mine), None);
        }
        assert_eq!(ask(2, 1, &yours), None);
        let first = hears_opened.recv().unwrap();
        assert_eq!(first, mine.path(&asset(1).blob));
        // A word lets the block it is in end, and then it sees that it is to
        // stop.
        std::thread::scope(|scope| {
            scope.spawn(|| waveforms.close_project(ProjectId(1)));
            let word = || {
                std::thread::sleep(Duration::from_millis(5));
                let _ = paces.send(());
            };
            while hears_opened
                .try_recv()
                .map(|next| assert_eq!(next, yours.path(&asset(1).blob)))
                .is_err()
            {
                word();
            }
        });
        drop(paces);

        let Ok(Event::WaveformReady { project, asset }) = heard.recv() else {
            panic!("expected WaveformReady");
        };
        assert_eq!(
            (project, asset),
            (ProjectId(2), AssetId(1)),
            "none for the closed one"
        );
        let known = ask(2, 1, &yours).unwrap();
        assert_eq!(known.channels, [[[0.5, 0.5]]]);
        assert!(heard.try_recv().is_err());
        assert!(hears_opened.try_recv().is_err(), "each is read once");
    }

    #[test]
    fn what_is_known_to_have_no_sound_is_not_read() {
        let video = |note: Option<&str>| {
            MediaSpec::Video(VideoSpec {
                width: 1,
                height: 1,
                codec: "vp9".to_owned(),
                frame_rate: Rational::whole(24),
                frames: 24,
                duration: Rational::whole(1),
                sound: Some(VideoSound::Silent {
                    note: note.map(str::to_owned),
                }),
            })
        };

        assert_eq!(known_missing(&video(None)), Some(Missing::Silent));
        let damaged = Missing::Unreadable("it is damaged".to_owned());
        assert_eq!(known_missing(&video(Some("it is damaged"))), Some(damaged));
        assert_eq!(known_missing(&asset(1).spec), None);
    }
}
