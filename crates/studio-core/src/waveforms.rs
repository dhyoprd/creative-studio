//! Waveforms: the lowest and highest values of any sound in a project, for a
//! client to draw without decoding media. One is worked out once for each
//! blob, in the background, and kept in the per-user cache, which can be
//! deleted at any time.

use std::collections::{BTreeSet, HashMap, VecDeque};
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
use crate::media::{AudioSpec, MediaError, MediaReader, MediaSpec, SoundFormat, VideoSound};
use crate::model::ProjectId;
use crate::time::{Rational, TimeRange};

mod file;

use file::{WaveformFile, WaveformWriter};

/// The samples of each channel that are read at a time.
const BLOCK: usize = 8192;
/// The most points a reply has.
const MOST_POINTS: u32 = 10_000;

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
    range: TimeRange,
    points: u32,
}

impl Stretch {
    /// What is in `range`, in so many `points`.
    pub(crate) fn new(range: TimeRange, points: u32) -> Result<Stretch, Error> {
        let refused = |reason: String| Err(Error::InvalidArgument { reason });
        let TimeRange { start, end } = range;
        if start < Rational::ZERO || end <= start {
            return refused(format!(
                "a waveform goes from 0 or later to later than that, not from {start} to {end}"
            ));
        }
        if !(1..=MOST_POINTS).contains(&points) {
            return refused(format!(
                "a waveform has from 1 to {MOST_POINTS} points, not {points}"
            ));
        }
        Ok(Stretch { range, points })
    }
}

/// Why a sound has no waveform, whichever project it is in.
#[derive(Debug, Clone, PartialEq)]
enum Missing {
    /// There is no sound.
    Silent,
    /// There is one, but it can't be read.
    Unreadable(String),
}

impl Missing {
    fn into_error(self, asset: AssetId) -> Error {
        match self {
            Missing::Silent => Error::AssetIsSilent { asset },
            Missing::Unreadable(reason) => Error::SoundUnreadable { asset, reason },
        }
    }
}

/// How making a waveform ended.
enum Made {
    Kept,
    Missing(Missing),
    /// Something was in the way that has nothing to do with the sound, such as
    /// a full disk.
    Failed(String),
    /// Its project closed.
    Cancelled,
}

impl From<MediaError> for Made {
    fn from(error: MediaError) -> Made {
        match error {
            MediaError::NoSound => Made::Missing(Missing::Silent),
            MediaError::Unsupported { reason } | MediaError::Decode { reason } => {
                Made::Missing(Missing::Unreadable(reason))
            }
            error => Made::Failed(format!("cannot read the sound: {error}")),
        }
    }
}

impl From<io::Error> for Made {
    fn from(error: io::Error) -> Made {
        Made::Failed(format!("cannot keep the waveform: {error}"))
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
    /// Those that there are none of, which nobody tries again.
    missing: HashMap<BlobHash, Missing>,
    /// What was in the way of those that failed. Whoever asks next is told,
    /// and one who asks after that starts it again.
    failed: HashMap<(ProjectId, AssetId), String>,
    /// The projects that are closed, for which nothing starts any more. No
    /// other project gets their ids.
    closed: BTreeSet<ProjectId>,
}

impl Work {
    fn current_of(&self, project: ProjectId) -> Option<&Current> {
        let current = self.current.as_ref();
        current.filter(|current| current.wanted.project == project)
    }
}

/// A waveform that a client asked for.
#[derive(Clone, PartialEq)]
struct Wanted {
    project: ProjectId,
    asset: AssetId,
    blob: BlobHash,
    /// The blob in the project's bundle.
    file: PathBuf,
    /// Its sound, as far as anybody has measured it.
    sound: Option<AudioSpec>,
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
    pub(crate) fn look_up(
        &self,
        project: ProjectId,
        asset: &Asset,
        blobs: &BlobStore,
        stretch: Stretch,
    ) -> Result<Option<Waveform>, Error> {
        if asset.kind().is_three_d() {
            return Err(Error::AssetIsThreeD { asset: asset.id });
        }
        if let Some(missing) = known_missing(&asset.spec) {
            return Err(missing.into_error(asset.id));
        }
        let failed = {
            let mut work = self.shared.work();
            if let Some(missing) = work.missing.get(&asset.blob) {
                return Err(missing.clone().into_error(asset.id));
            }
            work.failed.remove(&(project, asset.id))
        };
        // After what failed, so that one made in between is found.
        let path = self.shared.path(&asset.blob);
        let read = WaveformFile::open(&path).and_then(|file| {
            let read = |mut file: WaveformFile| file.read(stretch.range, stretch.points);
            file.map(read).transpose()
        });
        match read {
            Ok(Some(channels)) => return Ok(Some(Waveform { channels })),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot read a waveform; making it again");
                // Or it would be taken for a good one.
                let _ = std::fs::remove_file(path);
            }
        }
        if let Some(message) = failed {
            return Err(Error::Storage { message });
        }
        self.want(Wanted {
            project,
            asset: asset.id,
            blob: asset.blob,
            file: blobs.path(&asset.blob),
            sound: asset.spec.sound().cloned(),
        })?;
        Ok(None)
    }

    fn want(&self, wanted: Wanted) -> Result<(), Error> {
        let mut work = self.shared.work();
        let is_current = work.current.as_ref().is_some_and(|c| c.wanted == wanted);
        if is_current || work.waiting.contains(&wanted) {
            return Ok(());
        }
        if work.closed.contains(&wanted.project) {
            let project = wanted.project;
            return Err(Error::ProjectNotOpen { project });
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
    /// read any more, nor ever will be.
    pub(crate) fn close_project(&self, project: ProjectId) {
        let mut work = self.shared.work();
        work.closed.insert(project);
        work.waiting.retain(|wanted| wanted.project != project);
        work.failed.retain(|(of, _), _| *of != project);
        if let Some(current) = work.current_of(project) {
            current.cancelled.store(true, Ordering::Relaxed);
        }
        let is_reading = |work: &mut Work| work.current_of(project).is_some();
        let done = self.shared.moved_on.wait_while(work, is_reading);
        drop(done.unwrap_or_else(|e| e.into_inner()));
    }
}

/// Why media that is known to have no sound that can be read has none.
fn known_missing(spec: &MediaSpec) -> Option<Missing> {
    if let Some(note) = spec.unreadable_sound() {
        return Some(Missing::Unreadable(note.to_owned()));
    }
    let may_be_heard = spec.sound().is_some() || spec.is_sound_unmeasured();
    (!may_be_heard).then_some(Missing::Silent)
}

/// The thread that works them out, as long as it runs.
struct AtWork<'a>(&'a Shared);

impl Drop for AtWork<'_> {
    fn drop(&mut self) {
        // Otherwise it said so itself, and another may be at it by now.
        if std::thread::panicking() {
            self.0.work().is_at_work = false;
        }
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
        let _at_work = AtWork(self);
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
            let make = || self.make(&wanted, &cancelled).unwrap_or_else(|made| made);
            let made = panic::catch_unwind(AssertUnwindSafe(make));
            let made = made.unwrap_or_else(|_| {
                Made::Failed("reading the sound failed unexpectedly".to_owned())
            });
            let is_over = !matches!(made, Made::Cancelled);
            let Wanted { project, asset, .. } = wanted;
            let mut work = self.work();
            work.current = None;
            match made {
                Made::Kept | Made::Cancelled => {}
                Made::Missing(missing) => {
                    work.missing.insert(wanted.blob, missing);
                }
                Made::Failed(why) => {
                    work.failed.insert((project, asset), why);
                }
            }
            drop(work);
            self.moved_on.notify_all();
            if is_over {
                self.events
                    .publish(&Event::WaveformReady { project, asset });
            }
        }
    }

    /// Makes the waveform that is `wanted`, unless there is one by now because
    /// another project's sound is the same. Stops between blocks once
    /// `cancelled`. An error is only how it ended early.
    fn make(&self, wanted: &Wanted, cancelled: &AtomicBool) -> Result<Made, Made> {
        let path = self.path(&wanted.blob);
        if WaveformFile::open(&path)?.is_some() {
            return Ok(Made::Kept);
        }
        let is_cancelled = || cancelled.load(Ordering::Relaxed);
        let spec = match wanted.sound.clone() {
            Some(sound) => sound,
            None => match self.reader.measure_sound(&wanted.file, &is_cancelled)? {
                Some(VideoSound::Heard(sound)) => sound,
                Some(VideoSound::Silent { note }) => {
                    let missing = note.map_or(Missing::Silent, Missing::Unreadable);
                    return Ok(Made::Missing(missing));
                }
                None => return Ok(Made::Cancelled),
            },
        };
        let format = SoundFormat {
            sample_rate: file::RATE,
            ..SoundFormat::of(&spec)
        };
        let mut sound = self.reader.open_sound(&wanted.file, format)?;
        let channels = format.layout.channels();
        let length = spec.duration;
        let samples = (length.num().max(0) as u64).saturating_mul(file::RATE.into());
        let samples = samples / u64::from(length.den());
        let mut writer = WaveformWriter::new(&path, channels, samples)?;
        let mut block = vec![0.0; BLOCK * channels];
        loop {
            if is_cancelled() {
                return Ok(Made::Cancelled);
            }
            let count = sound.read(&mut block)?;
            if count == 0 {
                break;
            }
            writer.add(&block[..count * channels])?;
        }
        writer.finish()?;
        Ok(Made::Kept)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use super::*;
    use crate::media::VideoSpec;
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

    fn second() -> TimeRange {
        TimeRange {
            start: Rational::ZERO,
            end: Rational::whole(1),
        }
    }

    fn asset(id: u64) -> Asset {
        Asset {
            correction: Default::default(),
            id: AssetId(id),
            name: "song.opus".to_owned(),
            user_media: false,
            made_with: Vec::new(),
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
        let stretch = Stretch::new(second(), 1).unwrap();
        let ask = |project, id, blobs: &BlobStore| {
            let answer = waveforms.look_up(ProjectId(project), &asset(id), blobs, stretch);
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

        let ready = Event::WaveformReady {
            project: ProjectId(2),
            asset: AssetId(1),
        };
        assert_eq!(heard.recv(), Ok(ready), "none for the closed one");
        let known = ask(2, 1, &yours).unwrap();
        assert_eq!(known.channels, [[[0.5, 0.5]]]);
        assert!(heard.try_recv().is_err());
        assert!(hears_opened.try_recv().is_err(), "each is read once");
        // One who asks a moment too late is refused.
        let late = waveforms.look_up(ProjectId(1), &asset(2), &mine, stretch);
        let project = ProjectId(1);
        assert_eq!(late, Err(Error::ProjectNotOpen { project }));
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
