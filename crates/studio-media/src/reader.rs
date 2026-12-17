//! `studio-media`'s [`MediaReader`]: stills through `image`, video through
//! libav (ADR-0015), and half-size MJPEG proxies for playback.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use studio_core::{
    BlobHash, FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec, PixelFormat,
    PlaybackStream, Rational, YuvMatrix,
};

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

/// Probes and decodes image and video files.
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
                queued: Mutex::new(HashSet::new()),
                non_video: Mutex::new(HashSet::new()),
            })),
        }
    }

    /// Starts a background proxy build for `blob`, unless one is queued or
    /// already ready.
    fn queue_proxy(&self, file: &Path, blob: &BlobHash) {
        let Some(cache) = &self.cache else {
            return;
        };
        if cache.is_non_video(blob) {
            return;
        }
        if cache.proxy_path(blob).is_file() {
            return;
        }
        if !cache.claim(*blob) {
            return;
        }
        let source = file.to_path_buf();
        let encoding = self.decoding;
        let hash = *blob;
        let worker_cache = Arc::clone(cache);
        let spawned = std::thread::Builder::new()
            .name("studio-proxy".to_owned())
            .spawn(move || {
                let _guard = InFlightGuard {
                    cache: Arc::clone(&worker_cache),
                    blob: hash,
                };
                let _ = build_proxy(&source, &hash, encoding, &worker_cache);
            });
        if spawned.is_err() {
            cache.release(*blob);
        }
    }
}

impl MediaReader for Reader {
    /// Decodes a still in full, or a video's first frame after indexing all
    /// of its frames, so that whatever probes as supported also decodes.
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        readable(file)?;
        if let Some(spec) = proxy::probe(file)? {
            return Ok(spec);
        }
        probe_original(file, self.decoding)
    }

    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        readable(file)?;
        if let Some(stream) = proxy::open(file, request)? {
            return Ok(Box::new(stream));
        }
        open_original(file, request, self.decoding)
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

/// Probes an original media file, ignoring proxy detection.
fn probe_original(file: &Path, decoding: Decoding) -> Result<MediaSpec, MediaError> {
    if let Some(still) = Still::decode(file)? {
        return Ok(still.spec().clone());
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

/// Cached proxies, the blobs whose builds are in flight, and blobs known not
/// to be video.
#[derive(Debug)]
struct Cache {
    proxies_dir: PathBuf,
    queued: Mutex<HashSet<BlobHash>>,
    non_video: Mutex<HashSet<BlobHash>>,
}

impl Cache {
    fn proxy_path(&self, blob: &BlobHash) -> PathBuf {
        self.proxies_dir.join(blob.to_hex())
    }

    fn claim(&self, blob: BlobHash) -> bool {
        lock(&self.queued).insert(blob)
    }

    fn release(&self, blob: BlobHash) {
        lock(&self.queued).remove(&blob);
    }

    fn mark_non_video(&self, blob: BlobHash) {
        lock(&self.non_video).insert(blob);
    }

    fn is_non_video(&self, blob: &BlobHash) -> bool {
        lock(&self.non_video).contains(blob)
    }
}

/// Clears a blob's in-flight marker however its build ends.
struct InFlightGuard {
    cache: Arc<Cache>,
    blob: BlobHash,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.cache.release(self.blob);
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
        MediaSpec::Image(_) => {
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
    // The worker's InFlightGuard releases the blob's in-flight marker once
    // this function returns, after any destination rename.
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
