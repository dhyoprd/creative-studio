//! `studio-app`'s [`SessionHost`]: the work that spans engines (ADR-0018),
//! wired from `studio-media`'s reader and writer and `studio-render`'s
//! compositor.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use studio_core::{
    ExportControl, ExportError, ExportPlan, Frame, FrameRequest, FrameStream, HostStager,
    MediaReader, MediaSink, MediaWriter, PixelFormat, PlaybackError, PlaybackObserver,
    PlaybackPlan, PlaybackSession, PlaybackSink, SessionHost, TensorHandle, VideoEncoding,
};
use studio_media::PlaybackClock;
use studio_render::{Compositor, Renderer, TextureRegistry};

pub(crate) struct Session {
    reader: Arc<dyn MediaReader>,
    writer: Arc<dyn MediaWriter>,
    renderer: Arc<Renderer>,
    previews: Arc<TextureRegistry>,
    clock: Arc<dyn PlaybackClock>,
    /// One per device-owning engine; M1 has the renderer alone.
    stagers: Vec<Arc<dyn HostStager>>,
}

impl Session {
    pub(crate) fn with_clock(
        reader: Arc<dyn MediaReader>,
        writer: Arc<dyn MediaWriter>,
        renderer: Arc<Renderer>,
        previews: Arc<TextureRegistry>,
        clock: Arc<dyn PlaybackClock>,
    ) -> Session {
        Session {
            reader,
            writer,
            stagers: vec![renderer.clone()],
            renderer,
            previews,
            clock,
        }
    }

    /// Composites every frame of `plan` and writes it to `sink`.
    fn render(
        &self,
        plan: &ExportPlan,
        compositor: &mut Compositor,
        sink: &mut dyn MediaSink,
        control: &mut dyn ExportControl,
    ) -> Result<(), ExportError> {
        // The media of the Clips still to show, by their place in the plan.
        let mut open: BTreeMap<usize, Box<dyn FrameStream>> = BTreeMap::new();
        for index in 0..plan.frames {
            let (Some(time), Some(pts)) = (plan.timeline_time(index), plan.frame_time(index))
            else {
                return Err(failed("a frame's time doesn't fit in exact time"));
            };
            open.retain(|&clip, _| time < plan.clips[clip].end);
            let layer = match plan.showing(time) {
                None => None,
                Some((clip, at)) => {
                    let stream = match open.entry(clip) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let request = FrameRequest::new(PixelFormat::Nv12);
                            entry.insert(
                                self.reader
                                    .open(&plan.clips[clip].file, request)
                                    .map_err(failed)?,
                            )
                        }
                    };
                    stream.frame_at(at).map_err(failed)?
                }
            };
            let picture = compositor.composite(layer.as_ref()).map_err(failed)?;
            let frame = Frame {
                pts,
                width: plan.format.width(),
                height: plan.format.height(),
                format: PixelFormat::Nv12,
                color: Compositor::COLOR,
                data: self.host_bytes(picture)?,
            };
            sink.write_frame(&frame).map_err(failed)?;
            unless_cancelled(control.rendered(index + 1))?;
        }
        Ok(())
    }

    /// Reads `tensor` back through the stager that owns its device.
    fn host_bytes(&self, tensor: TensorHandle) -> Result<Vec<u8>, ExportError> {
        let stager = self
            .stagers
            .iter()
            .find(|stager| stager.stages(&tensor.device))
            .ok_or_else(|| failed("no engine can read the composited frame back"))?;
        stager
            .to_host(&tensor)
            .map_err(failed)?
            .into_host_bytes()
            .ok_or_else(|| failed("the composited frame was not staged to host memory"))
    }
}

impl SessionHost for Session {
    /// Renders beside the output path and renames over it once complete, so
    /// a failed or cancelled Export leaves whatever was there.
    fn export(
        &self,
        plan: &ExportPlan,
        control: &mut dyn ExportControl,
    ) -> Result<(), ExportError> {
        let path = &plan.settings.path;
        let mut compositor = self.renderer.compositor(plan.format).map_err(failed)?;
        let partial = Partial::beside(path);
        let mut sink = self
            .writer
            .create(
                &partial.0,
                &VideoEncoding {
                    codec: plan.settings.codec.into(),
                    width: plan.format.width(),
                    height: plan.format.height(),
                    frame_rate: plan.frame_rate,
                    format: PixelFormat::Nv12,
                    color: Compositor::COLOR,
                },
            )
            .map_err(failed)?;
        self.render(plan, &mut compositor, &mut *sink, control)?;
        sink.finish().map_err(failed)?;
        unless_cancelled(control.commit())?;
        std::fs::rename(&partial.0, path)
            .map_err(|error| failed(format!("cannot write {}: {error}", path.display())))
    }

    fn start_playback(
        &self,
        plan: PlaybackPlan,
        observer: Arc<dyn PlaybackObserver>,
    ) -> Result<Arc<dyn PlaybackSession>, PlaybackError> {
        studio_media::start_playback(
            plan,
            self.reader.clone(),
            self.previews.clone() as Arc<dyn PlaybackSink>,
            self.clock.clone(),
            observer,
        )
    }
}

fn unless_cancelled(control: ControlFlow<()>) -> Result<(), ExportError> {
    match control {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => Err(ExportError::Cancelled),
    }
}

fn failed(reason: impl Display) -> ExportError {
    ExportError::Failed {
        reason: reason.to_string(),
    }
}

/// The file an Export is written to until it is complete, removed if it
/// never is.
struct Partial(PathBuf);

impl Partial {
    fn beside(path: &Path) -> Partial {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut name = path.file_name().unwrap_or_default().to_owned();
        name.push(format!(
            ".{}-{}.partial",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Partial(path.with_file_name(name))
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        // Gone already once renamed.
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use studio_core::{
        BlobHash, ExportCodec, ExportControl, ExportPlan, ExportSettings, Format, FrameRequest,
        FrameStream, MediaError, MediaReader, MediaSpec, PixelFormat, PlannedClip, PlaybackStream,
        Rational, SessionHost,
    };
    use studio_media::{Decoding, Reader, SystemClock, Writer};
    use studio_render::{Renderer, TextureRegistry};

    use super::Session;

    /// Wraps the real cached reader and counts how the session opens clips.
    struct SpyReader {
        inner: Reader,
        open_calls: AtomicUsize,
        playback_open_calls: AtomicUsize,
    }

    impl SpyReader {
        fn with_cache(cache_dir: PathBuf) -> SpyReader {
            SpyReader {
                inner: Reader::with_cache(Decoding::Software, cache_dir),
                open_calls: AtomicUsize::new(0),
                playback_open_calls: AtomicUsize::new(0),
            }
        }
    }

    impl MediaReader for SpyReader {
        fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
            self.inner.probe(file)
        }

        fn open(
            &self,
            file: &Path,
            request: FrameRequest,
        ) -> Result<Box<dyn FrameStream>, MediaError> {
            self.open_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.open(file, request)
        }

        fn open_for_playback(
            &self,
            file: &Path,
            blob: &BlobHash,
            request: FrameRequest,
            target: (u32, u32),
        ) -> Result<PlaybackStream, MediaError> {
            self.playback_open_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.open_for_playback(file, blob, request, target)
        }

        fn playback_missed_deadline(&self, file: &Path, blob: &BlobHash) {
            self.inner.playback_missed_deadline(file, blob);
        }

        fn proxy_ready(&self, blob: &BlobHash) -> bool {
            self.inner.proxy_ready(blob)
        }

        fn proxy_file(&self, blob: &BlobHash) -> Option<PathBuf> {
            self.inner.proxy_file(blob)
        }
    }

    struct NoCancel;

    impl ExportControl for NoCancel {
        fn rendered(&mut self, _: u64) -> ControlFlow<()> {
            ControlFlow::Continue(())
        }

        fn commit(&mut self) -> ControlFlow<()> {
            ControlFlow::Continue(())
        }
    }

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).expect("exact rational")
    }

    fn counter() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../studio-media/tests/fixtures/counter-vp9.webm")
    }

    #[test]
    fn export_opens_original_media_only_even_with_a_proxy_cache() {
        let cache = tempfile::tempdir().expect("temporary cache directory");
        let out_dir = tempfile::tempdir().expect("temporary export directory");
        let output = out_dir.path().join("export.webm");

        let spy = Arc::new(SpyReader::with_cache(cache.path().to_path_buf()));
        let session = Session::with_clock(
            spy.clone(),
            Arc::new(Writer::new()),
            Arc::new(Renderer::new()),
            Arc::new(TextureRegistry::new()),
            Arc::new(SystemClock::new()),
        );
        let plan = ExportPlan {
            settings: ExportSettings {
                codec: ExportCodec::Vp9,
                path: output.clone(),
                range: None,
            },
            frame_rate: r(24, 1),
            format: Format::new(64, 48).expect("valid format"),
            first_frame: 0,
            frames: 4,
            clips: vec![PlannedClip {
                file: counter(),
                start: r(0, 24),
                end: r(4, 24),
                in_point: r(2, 24),
            }],
        };

        session
            .export(&plan, &mut NoCancel)
            .expect("export succeeds");

        assert_eq!(spy.playback_open_calls.load(Ordering::SeqCst), 0);
        assert!(spy.open_calls.load(Ordering::SeqCst) > 0);
        assert!(output.is_file(), "export wrote {}", output.display());

        let decoder = Reader::new(Decoding::Software);
        let MediaSpec::Video(video) =
            MediaReader::probe(&decoder, &output).expect("probe exported video")
        else {
            panic!("exported file is not a video");
        };
        assert_eq!((video.width, video.height), (64, 48));
        let mut stream = MediaReader::open(&decoder, &output, FrameRequest::new(PixelFormat::Nv12))
            .expect("open exported video");
        let frames: Vec<_> =
            std::iter::from_fn(|| stream.next_frame().expect("decode exported frame")).collect();
        assert_eq!(frames.len(), 4);
    }
}
