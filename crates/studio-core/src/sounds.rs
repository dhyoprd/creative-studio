//! Measuring the sound of videos that a project or the cache has held since
//! before M5, when nobody looked for any.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crate::blobs::{BlobHash, BlobStore};
use crate::exec::{Value, Values};
use crate::media::{MediaError, MediaReader, MediaSpec, VideoSound};
use crate::model::Project;
use crate::writer::WriterClient;

/// What sound the video `file` has. One whose sound can't be read counts as
/// having none, with a note. `None` if `cancelled`, if the file itself can't
/// be read, which says nothing about its sound, or if the reader can't tell.
fn measure(reader: &dyn MediaReader, file: &Path, cancelled: &AtomicBool) -> Option<VideoSound> {
    match reader.measure_sound(file, cancelled) {
        Ok(sound) => sound,
        Err(MediaError::Unreadable { reason }) => {
            tracing::warn!(file = %file.display(), %reason, "cannot measure a video's sound");
            None
        }
        Err(error) => Some(VideoSound::Silent {
            note: Some(error.to_string()),
        }),
    }
}

/// Measures the videos among `values`, whose media is in `blobs`, that are
/// still to be measured. Whether there were any.
pub(crate) fn measure_values(
    values: &mut Values,
    blobs: &BlobStore,
    reader: &dyn MediaReader,
) -> bool {
    let mut measured = false;
    for value in values.values_mut() {
        let Value::Media(media) = value else {
            continue;
        };
        if let MediaSpec::Video(video) = &mut media.spec
            && video.sound.is_none()
        {
            video.sound = measure(reader, &blobs.path(&media.blob), &AtomicBool::new(false));
            measured |= video.sound.is_some();
        }
    }
    measured
}

/// The videos of `project` whose sound nobody has measured, each once.
pub(crate) fn unmeasured(project: &Project) -> BTreeSet<BlobHash> {
    let assets = project.assets.iter();
    let unmeasured = assets.filter(|asset| asset.spec.is_sound_unmeasured());
    unmeasured.map(|asset| asset.blob).collect()
}

/// A thread measuring an open project's videos.
pub(crate) struct Measuring {
    cancelled: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Measuring {
    /// Measures `videos` in the background and tells `writer` of all of them
    /// at once, or of those it got to when it is stopped.
    pub(crate) fn start(
        videos: BTreeSet<BlobHash>,
        reader: Arc<dyn MediaReader>,
        writer: WriterClient,
    ) -> std::io::Result<Measuring> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let thread = std::thread::Builder::new()
            .name("studio-sounds".to_owned())
            .spawn(move || {
                let mut sounds = BTreeMap::new();
                for video in videos {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let file = writer.blobs().path(&video);
                    if let Some(sound) = measure(&*reader, &file, &stop) {
                        sounds.insert(video, sound);
                    }
                }
                if !sounds.is_empty()
                    && let Err(error) = writer.keep_sounds(sounds)
                {
                    tracing::warn!(%error, "cannot keep what sound the project's videos have");
                }
            })?;
        Ok(Measuring { cancelled, thread })
    }

    /// Returns once nothing more is read or told. The writer must be running.
    pub(crate) fn stop(self) {
        self.cancelled.store(true, Ordering::Relaxed);
        // If it panicked, the videos are measured the next time.
        let _ = self.thread.join();
    }
}
