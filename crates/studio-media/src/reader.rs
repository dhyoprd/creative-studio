//! `studio-media`'s [`MediaReader`]: stills through `image`, video and audio
//! through libav (ADR-0015), and half-size MJPEG proxies for playback.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use studio_core::{
    BlobHash, FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec, PixelFormat,
    PlaybackStream, Rational, SampleStream, SoundRequest, VideoSound, YuvMatrix,
};

use crate::audio;
use crate::libav::{self, Input, MjpegEncoder};
use crate::proxy::{self, ProxyWriter};
use crate::still::{Still, StillStream};
use crate::video::VideoStream;

/// Where video is decoded. M1 decodes in software only (ADR-0013); a
/// hardware variant joins later and is chosen when the reader is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Decoding {
    /// libav's own decoders on the CPU.
    #[default]
    Software,
}

/// Probes image, video and audio files, and decodes them.
#[derive(Debug, Clone)]
pub struct Reader {
    decoding: Decoding,
    cache: Option<Arc<Cache>>,
}

impl Reader {
    /// A reader that decodes video as `decoding` says.
    pub fn new(decoding: Decoding) -> Reader {
        libav::quiet_logging();
        Reader {
            decoding,
            cache: None,
        }
    }

    /// A reader that keeps playback proxies under `cache_dir` while decoding
    /// video as `decoding` says.
    pub fn with_cache(decoding: Decoding, cache_dir: impl Into<PathBuf>) -> Reader {
        libav::quiet_logging();
        Reader {
            decoding,
            cache: Some(Arc::new(Cache {
                proxies_dir: cache_dir.into().join("proxies"),
                builds: Mutex::default(),
                non_video: Mutex::new(HashSet::new()),
            })),
        }
    }

    /// Queues a background proxy build for `blob`, unless one is queued or
    /// already ready. One thread builds them, one after another, so that
    /// playback keeps the rest of the machine.
    fn queue_proxy(&self, file: &Path, blob: &BlobHash) {
        let Some(cache) = &self.cache else {
            return;
        };
        if cache.is_non_video(blob) || cache.proxy_path(blob).is_file() {
            return;
        }
        if !lock(&cache.builds).queue(file, *blob) {
            return;
        }
        let (worker, decoding) = (Arc::clone(cache), self.decoding);
        let spawned = std::thread::Builder::new()
            .name("studio-proxy".to_owned())
            .spawn(move || {
                let builder = Builder(worker);
                while let Some((source, blob)) = builder.next() {
                    let _ = build_proxy(&source, &blob, decoding, &builder.0);
                }
            });
        if spawned.is_err() {
            // Dropped, so that a later miss can ask again.
            *lock(&cache.builds) = Builds::default();
        }
    }
}

impl MediaReader for Reader {
    /// Decodes a still or audio in full, or a video's first frame after
    /// indexing all of its frames, so that whatever probes as supported also
    /// decodes. A video's sound is decoded in full too.
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        readable(file)?;
        if let Some(spec) = proxy::probe(file)? {
            return Ok(spec);
        }
        let mut spec = probe_original(file, self.decoding)?;
        if let MediaSpec::Video(video) = &mut spec {
            video.sound = audio::of_video(file, self.decoding, &AtomicBool::new(false))?;
        }
        Ok(spec)
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        readable(file)?;
        if let Some(stream) = proxy::open(file, request)? {
            return Ok(Box::new(stream));
        }
        open_original(file, request, self.decoding)
    }

    fn open_sound(
        &self,
        file: &Path,
        request: SoundRequest,
    ) -> Result<Box<dyn SampleStream>, MediaError> {
        readable(file)?;
        if proxy::probe(file)?.is_some() || Still::decode(file)?.is_some() {
            return Err(MediaError::NoSound);
        }
        Ok(Box::new(audio::open(file, request, self.decoding)?))
    }

    fn measure_sound(
        &self,
        file: &Path,
        cancelled: &AtomicBool,
    ) -> Result<Option<VideoSound>, MediaError> {
        readable(file)?;
        if proxy::probe(file)?.is_some() {
            return Ok(Some(VideoSound::Silent { note: None }));
        }
        audio::of_video(file, self.decoding, cancelled)
    }

    fn open_for_playback(
        &self,
        file: &Path,
        blob: &BlobHash,
        request: FrameRequest,
        target: (u32, u32),
    ) -> Result<PlaybackStream, MediaError> {
        let Some(cache) = &self.cache else {
            return Ok(PlaybackStream {
                stream: self.open(file, request)?,
                proxy: false,
            });
        };
        let proxy_path = cache.proxy_path(blob);
        if proxy_path.is_file() {
            match self.open(&proxy_path, request) {
                Ok(stream) => {
                    return Ok(PlaybackStream {
                        stream,
                        proxy: true,
                    });
                }
                Err(_) => {
                    // A damaged proxy is worse than no proxy: drop it, rebuild
                    // in the background, and play the original meanwhile.
                    let _ = std::fs::remove_file(&proxy_path);
                    self.queue_proxy(file, blob);
                }
            }
        }
        let stream = self.open(file, request)?;
        if needs_proxy(stream.spec(), target) {
            self.queue_proxy(file, blob);
        }
        Ok(PlaybackStream {
            stream,
            proxy: false,
        })
    }

    fn playback_missed_deadline(&self, file: &Path, blob: &BlobHash) {
        if self.cache.is_some() {
            self.queue_proxy(file, blob);
        }
    }

    fn proxy_ready(&self, blob: &BlobHash) -> bool {
        self.proxy_file(blob).is_some()
    }

    fn proxy_file(&self, blob: &BlobHash) -> Option<PathBuf> {
        let cache = self.cache.as_ref()?;
        let path = cache.proxy_path(blob);
        path.is_file().then_some(path)
    }
}

/// Probes an original media file, ignoring proxy detection, and leaving out
/// what sound a video has.
fn probe_original(file: &Path, decoding: Decoding) -> Result<MediaSpec, MediaError> {
    if let Some(still) = Still::decode(file)? {
        return Ok(still.spec().clone());
    }
    if let Some(audio) = audio::probe(file, decoding)? {
        return Ok(MediaSpec::Audio(audio));
    }
    let mut video = VideoStream::open(file, FrameRequest::new(PixelFormat::Nv12), decoding)?;
    match video.next_frame() {
        Ok(Some(_)) => Ok(video.spec().clone()),
        Ok(None) => Err(MediaError::Unsupported {
            reason: "none of its frames decodes".to_owned(),
        }),
        Err(MediaError::Decode { reason }) => Err(MediaError::Unsupported { reason }),
        Err(error) => Err(error),
    }
}

/// Opens an original media file, ignoring proxy detection.
fn open_original(
    file: &Path,
    request: FrameRequest,
    decoding: Decoding,
) -> Result<Box<dyn FrameStream>, MediaError> {
    if let Some(still) = Still::decode(file)? {
        return Ok(Box::new(StillStream::new(still, request)?));
    }
    Ok(Box::new(VideoStream::open(file, request, decoding)?))
}

/// Whether a stream is a video larger than playback's target size.
fn needs_proxy(spec: &MediaSpec, target: (u32, u32)) -> bool {
    matches!(
        spec,
        MediaSpec::Video(video) if video.width > target.0 || video.height > target.1
    )
}

/// Cached proxies, the builds under way, and blobs known not to be video.
#[derive(Debug)]
struct Cache {
    proxies_dir: PathBuf,
    builds: Mutex<Builds>,
    non_video: Mutex<HashSet<BlobHash>>,
}

impl Cache {
    fn proxy_path(&self, blob: &BlobHash) -> PathBuf {
        self.proxies_dir.join(blob.to_hex())
    }

    fn mark_non_video(&self, blob: BlobHash) {
        lock(&self.non_video).insert(blob);
    }

    fn is_non_video(&self, blob: &BlobHash) -> bool {
        lock(&self.non_video).contains(blob)
    }
}

/// The proxies still to build, and the one being built.
#[derive(Debug, Default)]
struct Builds {
    waiting: VecDeque<(PathBuf, BlobHash)>,
    building: Option<BlobHash>,
    /// Whether a thread is working through them.
    running: bool,
}

impl Builds {
    /// Queues a build of `blob`'s proxy, unless it is queued already. Whether
    /// a thread must be started to work through the queue, as it must when
    /// the last one died with builds waiting.
    fn queue(&mut self, file: &Path, blob: BlobHash) -> bool {
        let queued = self.waiting.iter().any(|(_, waiting)| *waiting == blob);
        if !queued && self.building != Some(blob) {
            self.waiting.push_back((file.to_owned(), blob));
        }
        !std::mem::replace(&mut self.running, true)
    }
}

/// The thread working through a [`Cache`]'s builds.
struct Builder(Arc<Cache>);

impl Builder {
    /// The next build, now under way, or `None` if none is left, which ends
    /// the thread's turn.
    fn next(&self) -> Option<(PathBuf, BlobHash)> {
        let mut builds = lock(&self.0.builds);
        let next = builds.waiting.pop_front();
        builds.building = next.as_ref().map(|(_, blob)| *blob);
        builds.running = next.is_some();
        next
    }
}

impl Drop for Builder {
    /// After a build that panicked, leaves the rest to the thread that the
    /// next missed deadline starts.
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut builds = lock(&self.0.builds);
            builds.building = None;
            builds.running = false;
        }
    }
}

/// Removes a temporary proxy file unless the build places it.
struct TempCleanup {
    path: Option<PathBuf>,
}

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Builds a half-size MJPEG proxy for the video `source` and atomically
/// places it at the blob's cache path.
fn build_proxy(
    source: &Path,
    blob: &BlobHash,
    decoding: Decoding,
    cache: &Cache,
) -> Result<(), MediaError> {
    let destination = cache.proxy_path(blob);
    if destination.is_file() {
        return Ok(());
    }
    readable(source)?;
    let spec = match probe_original(source, decoding)? {
        MediaSpec::Video(spec) => spec,
        MediaSpec::Image(_) | MediaSpec::Audio(_) => {
            cache.mark_non_video(*blob);
            return Ok(());
        }
    };
    let half = Rational::new(1, 2).expect("a non-zero denominator");
    let half_tick = Input::open(source)?
        .time_base()
        .checked_mul(half)
        .unwrap_or(Rational::ZERO);
    let half_width = (spec.width / 2).max(1);
    let half_height = (spec.height / 2).max(1);
    let request = FrameRequest {
        format: PixelFormat::Nv12,
        max_size: Some((half_width, half_height)),
    };
    let mut stream = open_original(source, request, decoding)?;
    std::fs::create_dir_all(&cache.proxies_dir).map_err(|error| MediaError::Encode {
        reason: format!("cannot create the proxy cache: {error}"),
    })?;
    let temp = temporary_path(&cache.proxies_dir, blob);
    let mut cleanup = TempCleanup { path: None };
    let mut writer: Option<ProxyWriter> = None;
    let mut encoder: Option<(MjpegEncoder, YuvMatrix)> = None;
    while let Some(frame) = stream.next_frame()? {
        if frame.format != PixelFormat::Nv12
            || frame.data.len() != PixelFormat::Nv12.frame_len(frame.width, frame.height)
        {
            return Err(MediaError::Decode {
                reason: "the proxy source did not decode as NV12".to_owned(),
            });
        }
        if writer.is_none() {
            let new_writer = ProxyWriter::create(
                &temp,
                frame.width,
                frame.height,
                spec.frame_rate,
                spec.duration,
                half_tick,
            )?;
            cleanup.path = Some(temp.clone());
            let new_encoder = MjpegEncoder::new(frame.width, frame.height, frame.color.matrix)?;
            writer = Some(new_writer);
            encoder = Some((new_encoder, frame.color.matrix));
        }
        let current = encoder.as_mut().expect("created with the writer");
        if frame.color.matrix != current.1 {
            return Err(MediaError::Decode {
                reason: "the source's colour matrix changed mid-stream".to_owned(),
            });
        }
        let jpeg = current.0.encode_nv12(&frame.data)?;
        writer
            .as_mut()
            .expect("created with the encoder")
            .write_frame(frame.pts, &jpeg)?;
    }
    let Some(writer) = writer else {
        return Err(MediaError::Unsupported {
            reason: "it has no frames to proxy".to_owned(),
        });
    };
    writer.finish()?;
    drop(stream);
    if let Err(error) = std::fs::rename(&temp, &destination) {
        if !destination.is_file() {
            return Err(MediaError::Encode {
                reason: format!("cannot place the proxy: {error}"),
            });
        }
        // Another build placed the complete file first; leave the temp path
        // armed so TempCleanup removes our copy on return.
        return Ok(());
    }
    cleanup.path = None;
    Ok(())
}

fn temporary_path(dir: &Path, blob: &BlobHash) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    dir.join(format!(
        ".{}.{}.{}.{}.tmp",
        blob.to_hex(),
        std::process::id(),
        nanos,
        serial
    ))
}

/// Fails with [`MediaError::Unreadable`] unless `file` is a file this
/// process can open.
fn readable(file: &Path) -> Result<(), MediaError> {
    let unreadable = |reason: String| MediaError::Unreadable { reason };
    let opened = std::fs::File::open(file).map_err(|error| unreadable(error.to_string()))?;
    let metadata = opened
        .metadata()
        .map_err(|error| unreadable(error.to_string()))?;
    if metadata.is_dir() {
        return Err(unreadable("it is a folder".to_owned()));
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Refuses a seek before the first frame, which every stream starts at 0.
pub(crate) fn check_seek(time: Rational) -> Result<(), MediaError> {
    if time < Rational::ZERO {
        return Err(MediaError::InvalidRequest {
            reason: format!("a seek to {time} s is before the first frame"),
        });
    }
    Ok(())
}
