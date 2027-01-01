//! `studio-app`'s [`SessionHost`]: the work that spans engines (ADR-0018),
//! wired from `studio-media`'s reader and writer and `studio-render`'s
//! compositor.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use studio_core::{
    ExportControl, ExportError, ExportPlan, Exported, Frame, FrameRequest, FrameStream, HostStager,
    ListeningVolume, MediaError, MediaReader, MediaSink, MediaWriter, PixelFormat, PlaybackError,
    PlaybackObserver, PlaybackPlan, PlaybackSession, PlaybackTrack, SessionHost, SoundFormat,
    SoundLevel, TensorHandle, VideoEncoding,
};
use studio_media::{Mixer, Player};
use studio_render::{Compositor, Renderer};

pub(crate) struct Session {
    reader: Arc<dyn MediaReader>,
    writer: Arc<dyn MediaWriter>,
    renderer: Arc<Renderer>,
    player: Player,
    /// One per device-owning engine; M1 has the renderer alone.
    stagers: Vec<Arc<dyn HostStager>>,
}

impl Session {
    pub(crate) fn new(
        reader: Arc<dyn MediaReader>,
        writer: Arc<dyn MediaWriter>,
        renderer: Arc<Renderer>,
        player: Player,
    ) -> Session {
        Session {
            reader,
            writer,
            stagers: vec![renderer.clone()],
            renderer,
            player,
        }
    }

    /// Composites every frame of `plan` and writes it to `sink`, with its sound.
    fn render(
        &self,
        plan: &ExportPlan,
        compositor: &mut Compositor,
        sink: &mut dyn MediaSink,
        control: &mut dyn ExportControl,
    ) -> Result<Exported, ExportError> {
        let mut sound = (plan.sounds.as_deref()).map(|tracks| Sound {
            tracks,
            mixer: Mixer::new(self.reader.clone()),
            mixed: Vec::new(),
            over_full_scale: false,
        });
        // The media of the Clips still to show, by their place in the plan.
        let mut open: BTreeMap<usize, Box<dyn FrameStream>> = BTreeMap::new();
        for index in 0..plan.frames {
            let (Some(time), Some(pts), Some(samples)) = (
                plan.timeline_time(index),
                plan.frame_time(index),
                plan.samples(index),
            ) else {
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
            if let Some(sound) = &mut sound {
                sound.write(samples, sink).map_err(failed)?;
            }
            unless_cancelled(control.rendered(index + 1))?;
        }
        Ok(Exported {
            over_full_scale: sound.is_some_and(|sound| sound.over_full_scale),
        })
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

/// The sound of an Export, mixed as its frames are written.
struct Sound<'a> {
    tracks: &'a [PlaybackTrack],
    mixer: Mixer,
    mixed: Vec<f32>,
    /// Whether any of it was over full scale so far.
    over_full_scale: bool,
}

/// The most samples of each channel mixed at once: a frame can last long.
const BLOCK: u64 = 4800;

impl Sound<'_> {
    /// Writes these samples of the Timeline to `sink`.
    fn write(&mut self, samples: Range<u64>, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        let mut from = samples.start;
        while from < samples.end {
            let count = BLOCK.min(samples.end - from);
            let channels = SoundFormat::PROJECT.layout.channels();
            self.mixed.resize(count as usize * channels, 0.0);
            self.mixer.mix(self.tracks, from, &mut self.mixed)?;
            let peak = (self.mixed.iter()).fold(0.0, |peak: f32, sample| peak.max(sample.abs()));
            self.over_full_scale |= SoundLevel::of(peak).is_over;
            // As it is when it is played.
            for sample in &mut self.mixed {
                *sample = sample.clamp(-1.0, 1.0);
            }
            sink.write_sound(&self.mixed)?;
            from += count;
        }
        Ok(())
    }
}

impl SessionHost for Session {
    /// Renders beside the output path and renames over it once complete, so
    /// a failed or cancelled Export leaves whatever was there.
    fn export(
        &self,
        plan: &ExportPlan,
        control: &mut dyn ExportControl,
    ) -> Result<Exported, ExportError> {
        let path = &plan.settings.path;
        let mut compositor = self.renderer.compositor(plan.format).map_err(failed)?;
        let partial = Partial::beside(path);
        let encoding = VideoEncoding {
            codec: plan.settings.codec.into(),
            width: plan.format.width(),
            height: plan.format.height(),
            frame_rate: plan.frame_rate,
            format: PixelFormat::Nv12,
            color: Compositor::COLOR,
        };
        let sink = match plan.sounds {
            Some(_) => {
                let format = SoundFormat::PROJECT;
                (self.writer).create_with_sound(&partial.0, &encoding, format)
            }
            None => self.writer.create(&partial.0, &encoding),
        };
        let mut sink = sink.map_err(failed)?;
        let exported = self.render(plan, &mut compositor, &mut *sink, control)?;
        sink.finish().map_err(failed)?;
        unless_cancelled(control.commit())?;
        std::fs::rename(&partial.0, path)
            .map_err(|error| failed(format!("cannot write {}: {error}", path.display())))?;
        Ok(exported)
    }

    fn start_playback(
        &self,
        plan: PlaybackPlan,
        observer: Arc<dyn PlaybackObserver>,
    ) -> Result<Arc<dyn PlaybackSession>, PlaybackError> {
        self.player.start(plan, observer)
    }

    fn set_listening_volume(&self, volume: ListeningVolume) {
        self.player.set_volume(volume);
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use studio_core::{
        BlobHash, ExportCodec, ExportControl, ExportPlan, ExportSettings, Fade, FadeShape, Format,
        Frame, FrameRequest, FrameStream, FrameStreamId, Gain, HeardClip, MediaError, MediaReader,
        MediaSink, MediaSpec, MediaWriter, PixelFormat, PlannedClip, PlaybackClip,
        PlaybackObserver, PlaybackPlan, PlaybackSound, PlaybackStopReason, PlaybackStream,
        PlaybackTrack, Rational, SampleDepth, SessionHost, SoundFormat, SoundLevels, TimeRange,
        TrackSound, VideoEncoding,
    };
    use studio_media::{Decoding, ManualDevice, Player, Reader, SystemClock, Writer};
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
        let previews = Arc::new(TextureRegistry::new());
        let clock = Arc::new(SystemClock::new());
        let session = Session::new(
            spy.clone(),
            Arc::new(Writer::new()),
            Arc::new(Renderer::new()),
            Player::new(spy.clone(), previews, clock, None),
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
            sounds: None,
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

    /// Keeps the sound it is given, and no picture.
    #[derive(Clone, Default)]
    struct SpyWriter(Arc<Mutex<Vec<f32>>>);

    impl MediaWriter for SpyWriter {
        fn create(&self, _: &Path, _: &VideoEncoding) -> Result<Box<dyn MediaSink>, MediaError> {
            unreachable!("the plan has sound")
        }

        fn create_with_sound(
            &self,
            file: &Path,
            _: &VideoEncoding,
            sound: SoundFormat,
        ) -> Result<Box<dyn MediaSink>, MediaError> {
            assert_eq!(sound, SoundFormat::PROJECT);
            std::fs::write(file, "a film").unwrap();
            Ok(Box::new(self.clone()))
        }

        fn create_timed(
            &self,
            _: &Path,
            _: &VideoEncoding,
            _: Rational,
        ) -> Result<Box<dyn MediaSink>, MediaError> {
            unreachable!("an Export has a constant rate")
        }

        fn write_still(&self, _: &Path, _: &Frame) -> Result<(), MediaError> {
            unreachable!("an Export is a video")
        }
    }

    impl MediaSink for SpyWriter {
        fn write_frame(&mut self, _: &Frame) -> Result<(), MediaError> {
            Ok(())
        }

        fn write_sound(&mut self, samples: &[f32]) -> Result<(), MediaError> {
            self.0.lock().unwrap().extend(samples);
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<(), MediaError> {
            Ok(())
        }
    }

    struct Deaf;

    impl PlaybackObserver for Deaf {
        fn position(&self, _: FrameStreamId, _: Rational, _: Option<SoundLevels>) {}
        fn sound(&self, _: FrameStreamId, _: PlaybackSound) {}
        fn stopped(&self, _: FrameStreamId, _: PlaybackStopReason, _: u64) {}
    }

    /// At a rate whose frames aren't whole samples, from the middle of a fade on
    /// and over full scale.
    #[test]
    fn an_export_is_given_the_very_samples_that_are_played() {
        let dir = tempfile::tempdir().unwrap();
        let sound = dir.path().join("rising.wav");
        let mut sink = Writer::new()
            .create_sound(&sound, SoundFormat::PROJECT, SampleDepth::Float32)
            .unwrap();
        let samples = (0..2 * 24_000).map(|index| index as f32 / 40_000.0 - 0.6);
        sink.write(&Vec::from_iter(samples)).unwrap();
        sink.finish().unwrap();
        let rises = Fade {
            start: 1000,
            samples: 9000,
            shape: FadeShape::EvenPower,
        };
        let heard = |start, gain| HeardClip {
            gain: Gain::new(gain).unwrap(),
            rises: Some(rises),
            ..HeardClip::plain(PlaybackClip {
                blob: BlobHash::of(b"sound"),
                file: sound.clone(),
                start: r(start, 48_000),
                end: r(start + 20_000, 48_000),
                in_point: r(33, 48_000),
            })
        };
        let track = |gain, clip| PlaybackTrack {
            sound: TrackSound {
                gain: Gain::new(gain).unwrap(),
                ..TrackSound::default()
            },
            clips: vec![clip],
        };
        let sounds = vec![track(-250, heard(1000, 700)), track(0, heard(5001, 1130))];
        let (frame_rate, format) = (r(30_000, 1001), Format::new(64, 48).unwrap());
        let reader = Arc::new(Reader::new(Decoding::Software));
        let (writer, device) = (SpyWriter::default(), ManualDevice::new());
        let session = Session::new(
            reader.clone(),
            Arc::new(writer.clone()),
            Arc::new(Renderer::new()),
            Player::new(
                reader,
                Arc::new(TextureRegistry::new()),
                Arc::new(SystemClock::new()),
                Some(Arc::new(device.clone())),
            ),
        );
        let plan = ExportPlan {
            settings: ExportSettings {
                codec: ExportCodec::Vp9,
                path: dir.path().join("out.webm"),
                range: None,
            },
            frame_rate,
            format,
            first_frame: 3,
            frames: 11,
            clips: Vec::new(),
            sounds: Some(sounds.clone()),
        };
        let window = [0, 11].map(|frame| plan.timeline_time(frame).unwrap());

        let exported = session.export(&plan, &mut NoCancel).unwrap();

        let playback = session.start_playback(
            PlaybackPlan {
                frame_rate,
                format,
                clips: Vec::new(),
                sounds,
                start: window[0],
                range: Some(TimeRange {
                    start: window[0],
                    end: window[1],
                }),
                looping: false,
                paused: true,
                source_end: r(1, 1),
            },
            Arc::new(Deaf),
        );
        let playback = playback.unwrap();
        playback.resume().unwrap();
        // Frames 3 to 14, of 1601.6 samples each.
        let count = 22_423 - 4805;
        device.play(count);
        let played = device.take_played();
        let written = writer.0.lock().unwrap().clone();
        assert_eq!((written.len(), played.len()), (2 * count, 2 * count));
        let wrong = written.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(wrong, None);
        assert!(exported.over_full_scale);
    }
}
