//! The texture registry (ADR-0011): the [`PreviewSink`] of every build. Each
//! stream has a ring of three `Rgba8Unorm` display textures that Frames are
//! tonemapped into, on this engine's own submit. A viewport in this process
//! resolves a stream to its ring and draws the latest texture, with no copy;
//! anything else reads the latest Frame back to host memory.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use studio_core::{
    ColorMeta, ColorRange, Format, Frame, FrameStreamId, PixelFormat, PlaybackError, PlaybackSink,
    PreviewSink, Rational, YuvMatrix,
};

use crate::compositor::{check_size, fitted};
use crate::display::{Display, Picture, canvas_texture, display_texture};
use crate::renderer::{Gpu, RenderError};

/// How many display textures a stream cycles through: one on screen, one
/// being drawn, one spare while a draw is still in flight.
const RING: usize = 3;
/// How often it is asked whether the GPU is done.
const ASK_AGAIN: Duration = Duration::from_micros(300);

/// Nothing is shown yet.
const NONE: usize = usize::MAX;

/// What a registry tells whoever wants to draw again.
type Repaint = Arc<dyn Fn() + Send + Sync>;

/// A cheap callback told when a stream shows a new Frame.
type Watcher = Arc<dyn Fn() + Send + Sync>;

/// A stream's display textures. Cloning it shares them.
#[derive(Clone)]
pub struct Ring {
    textures: Arc<[wgpu::Texture; RING]>,
    presented: Arc<AtomicUsize>,
}

impl Ring {
    /// The stream's three display textures. They are made once, for as long
    /// as the registry keeps the stream.
    pub fn textures(&self) -> &[wgpu::Texture; RING] {
        &self.textures
    }

    /// Which of the textures holds the latest Frame, if one has been shown.
    pub fn latest(&self) -> Option<usize> {
        match self.presented.load(Ordering::Acquire) {
            NONE => None,
            slot => Some(slot),
        }
    }
}

/// One stream: its ring, the canvas it is drawn on, and what it last showed.
struct Stream {
    ring: Ring,
    canvas: wgpu::TextureView,
    /// Held while drawing, so one stream's Frames show in order.
    shown: Mutex<Option<Shown>>,
    /// The time of the latest Frame shown.
    showing_at: Mutex<Option<Rational>>,
    /// When it was last drawn on or taken to be drawn, in the registry's
    /// count of uses.
    used: AtomicU64,
}

#[derive(Clone, Copy)]
struct Shown {
    slot: usize,
    pts: Rational,
}

/// Everything one call to [`TextureRegistry::show`] needs to draw a Frame.
struct ToShow<'a> {
    gpu: &'a Gpu,
    display: &'a Display,
    picture: Option<&'a Picture>,
    size: (u32, u32),
    layer_size: Option<(u32, u32)>,
    pts: Rational,
}

/// Every stream's ring of display textures.
pub struct TextureRegistry {
    next: AtomicU64,
    uses: AtomicU64,
    streams: Mutex<BTreeMap<FrameStreamId, Arc<Stream>>>,
    repaint: Mutex<Option<Repaint>>,
    watchers: Mutex<BTreeMap<u64, (FrameStreamId, Watcher)>>,
    next_watch: AtomicU64,
    display: OnceLock<Display>,
}

impl TextureRegistry {
    /// The most streams the registry keeps; opening a ring beyond it lets
    /// the longest unused stream go, so previews don't pile up on the GPU and
    /// one still being shown on, or on screen, stays.
    pub const MAX_STREAMS: usize = 32;

    pub fn new() -> TextureRegistry {
        TextureRegistry {
            next: AtomicU64::new(0),
            uses: AtomicU64::new(0),
            streams: Mutex::default(),
            repaint: Mutex::default(),
            watchers: Mutex::default(),
            next_watch: AtomicU64::new(0),
            display: OnceLock::new(),
        }
    }

    /// Calls `repaint` after each Frame is shown, from the thread that
    /// pushed it. A window passes its own request to repaint.
    pub fn on_present(&self, repaint: impl Fn() + Send + Sync + 'static) {
        *lock(&self.repaint) = Some(Arc::new(repaint));
    }

    /// Calls `on_frame` after each Frame of `stream` is shown, from the
    /// thread that pushed it and before [`read_back`](Self::read_back) gives
    /// that Frame to anybody. `on_frame` can't read it back itself: it would
    /// wait for its own end. Returns a handle for
    /// [`unwatch`](Self::unwatch).
    pub fn watch(&self, stream: FrameStreamId, on_frame: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.next_watch.fetch_add(1, Ordering::Relaxed);
        lock(&self.watchers).insert(id, (stream, Arc::new(on_frame)));
        id
    }

    /// Stops the watcher `id` from being called again.
    pub fn unwatch(&self, id: u64) {
        lock(&self.watchers).remove(&id);
    }

    /// `stream`'s ring to draw from, once a Frame has been shown on it and
    /// for as long as the registry keeps it. Taking it counts as a use of the
    /// stream, so one that is on screen is kept.
    pub fn ring(&self, stream: FrameStreamId) -> Option<Ring> {
        let stream = self.stream(stream)?;
        stream.used.store(self.next_use(), Ordering::Relaxed);
        Some(stream.ring.clone())
    }

    /// Whether the registry keeps a ring for `stream`.
    pub fn holds(&self, stream: FrameStreamId) -> bool {
        self.stream(stream).is_some()
    }

    /// Shows `frame` as the latest of `stream`. Its size, which a first Frame
    /// sets for the ring, is the ring's for good: a Frame of another shape is
    /// fitted whole and centred, on black. A Frame that cannot be shown
    /// leaves the stream as it was.
    pub fn present(&self, stream: FrameStreamId, frame: &Frame) -> Result<(), RenderError> {
        let (gpu, display) = self.display()?;
        let picture = display.picture(&gpu, frame)?;
        let size = (frame.width, frame.height);
        self.show(
            stream,
            ToShow {
                gpu: &gpu,
                display,
                picture: Some(&picture),
                size,
                layer_size: Some(size),
                pts: frame.pts,
            },
        )
    }

    /// Shows linear light, `width` by `height` pixels of RGBA, as the latest
    /// of `stream`: what a renderer working in linear `Rgba16Float` hands
    /// over. Light outside 0 to 1 clamps, since the display is SDR.
    pub fn present_linear(
        &self,
        stream: FrameStreamId,
        width: u32,
        height: u32,
        light: &[[f32; 4]],
    ) -> Result<(), RenderError> {
        let (gpu, display) = self.display()?;
        let picture = display.linear(&gpu, width, height, light)?;
        self.show(
            stream,
            ToShow {
                gpu: &gpu,
                display,
                picture: Some(&picture),
                size: (width, height),
                layer_size: Some((width, height)),
                pts: Rational::ZERO,
            },
        )
    }

    /// Shows `layer` at `pts`, or a black frame when there is no layer, as
    /// the latest of `stream`. The stream's ring is `format`'s size; a layer
    /// of another shape is fitted whole and centred, on black.
    pub fn present_layer(
        &self,
        stream: FrameStreamId,
        format: Format,
        pts: Rational,
        layer: Option<&Frame>,
    ) -> Result<(), RenderError> {
        let (gpu, display) = self.display()?;
        let picture = layer
            .map(|layer| display.picture(&gpu, layer))
            .transpose()?;
        let size = (format.width(), format.height());
        let layer_size = layer.map(|layer| (layer.width, layer.height));
        self.show(
            stream,
            ToShow {
                gpu: &gpu,
                display,
                picture: picture.as_ref(),
                size,
                layer_size,
                pts,
            },
        )
    }

    /// The time of the latest Frame `stream` showed. It doesn't wait for one
    /// that is being drawn.
    pub fn showing_at(&self, stream: FrameStreamId) -> Option<Rational> {
        *lock(&self.stream(stream)?.showing_at)
    }

    /// The latest Frame `stream` showed, as its display texture holds it:
    /// `Rgba8`, in the ring's size, encoded for an SDR display.
    pub fn read_back(&self, stream: FrameStreamId) -> Option<Frame> {
        let stream = self.stream(stream)?;
        let shown = lock(&stream.shown);
        let Shown { slot, pts } = (*shown)?;
        let gpu = Gpu::shared(None).ok()?;
        let texture = &stream.ring.textures[slot];
        let (width, height) = (texture.width(), texture.height());
        let data = read_pixels(&gpu, texture)?;
        Some(Frame {
            pts,
            width,
            height,
            format: PixelFormat::Rgba8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt709,
                range: ColorRange::Full,
            },
            data,
        })
    }

    fn next_use(&self) -> u64 {
        self.uses.fetch_add(1, Ordering::Relaxed)
    }

    fn next_stream(&self) -> FrameStreamId {
        FrameStreamId(self.next.fetch_add(1, Ordering::Relaxed))
    }

    fn display(&self) -> Result<(Arc<Gpu>, &Display), RenderError> {
        let gpu = Gpu::shared(None)?;
        let display = self.display.get_or_init(|| Display::new(&gpu.device));
        Ok((gpu, display))
    }

    fn show(&self, id: FrameStreamId, to_show: ToShow<'_>) -> Result<(), RenderError> {
        let ToShow {
            gpu,
            display,
            picture,
            size,
            layer_size,
            pts,
        } = to_show;
        let stream = self.stream_for(id, gpu, size)?;
        {
            let mut shown = lock(&stream.shown);
            let ring = &stream.ring;
            let slot = shown.map_or(0, |shown| (shown.slot + 1) % RING);
            let target = ring.textures[slot].create_view(&Default::default());
            let (width, height) = (ring.textures[0].width(), ring.textures[0].height());
            let at = match picture {
                Some(_) => fitted(layer_size.unwrap_or(size), (width, height)),
                None => [0.0; 4],
            };
            display.render(gpu, picture, at, &stream.canvas, &target);
            *shown = Some(Shown { slot, pts });
            *lock(&stream.showing_at) = Some(pts);
            ring.presented.store(slot, Ordering::Release);
            // Before anybody can read the Frame back: whoever did, and was
            // told of it only then, would take it for another.
            let watchers: Vec<Watcher> = lock(&self.watchers)
                .values()
                .filter(|(stream, _)| *stream == id)
                .map(|(_, watcher)| watcher.clone())
                .collect();
            for watcher in watchers {
                watcher();
            }
        }
        let repaint = lock(&self.repaint).clone();
        if let Some(repaint) = repaint {
            repaint();
        }
        Ok(())
    }

    fn stream(&self, id: FrameStreamId) -> Option<Arc<Stream>> {
        lock(&self.streams).get(&id).cloned()
    }

    /// `id`'s stream, made at `size` if this is its first Frame.
    fn stream_for(
        &self,
        id: FrameStreamId,
        gpu: &Gpu,
        size: (u32, u32),
    ) -> Result<Arc<Stream>, RenderError> {
        let mut streams = lock(&self.streams);
        let order = self.next_use();
        if let Some(stream) = streams.get(&id) {
            stream.used.store(order, Ordering::Relaxed);
            return Ok(stream.clone());
        }
        let (width, height) = size;
        check_size(gpu, width, height)?;
        let stream = Arc::new(Stream {
            ring: Ring {
                textures: Arc::new(std::array::from_fn(|_| display_texture(gpu, width, height))),
                presented: Arc::new(AtomicUsize::new(NONE)),
            },
            canvas: canvas_texture(gpu, width, height),
            shown: Mutex::new(None),
            showing_at: Mutex::new(None),
            used: AtomicU64::new(order),
        });
        streams.insert(id, stream.clone());
        while streams.len() > Self::MAX_STREAMS {
            let idle = streams
                .iter()
                .min_by_key(|(_, stream)| stream.used.load(Ordering::Relaxed))
                .map(|(&id, _)| id);
            let Some(idle) = idle else { break };
            streams.remove(&idle);
        }
        Ok(stream)
    }
}

impl Default for TextureRegistry {
    fn default() -> TextureRegistry {
        TextureRegistry::new()
    }
}

impl PreviewSink for TextureRegistry {
    fn open_stream(&self) -> FrameStreamId {
        self.next_stream()
    }

    /// A preview is best effort: a Frame that cannot be shown, for want of a
    /// GPU or of samples, leaves the stream as it was.
    fn push(&self, stream: FrameStreamId, frame: &Frame) {
        let _ = self.present(stream, frame);
    }
}

impl PlaybackSink for TextureRegistry {
    fn open_playback_stream(&self) -> FrameStreamId {
        self.next_stream()
    }

    fn present_layer(
        &self,
        stream: FrameStreamId,
        format: Format,
        pts: Rational,
        layer: Option<&Frame>,
    ) -> Result<(), PlaybackError> {
        TextureRegistry::present_layer(self, stream, format, pts, layer).map_err(|e| {
            PlaybackError::Failed {
                reason: e.to_string(),
            }
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update is a single store.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `texture`'s pixels of four bytes, tightly packed, once the GPU has drawn them. It
/// waits for that without keeping anybody else from the GPU.
pub(crate) fn read_pixels(gpu: &Gpu, texture: &wgpu::Texture) -> Option<Vec<u8>> {
    let (width, height) = (texture.width(), texture.height());
    let row = 4 * width;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("display readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    let (mapped, result) = mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |outcome| {
        let _ = mapped.send(outcome);
    });
    let outcome = loop {
        gpu.device.poll(wgpu::PollType::Poll).ok()?;
        match result.try_recv() {
            Err(TryRecvError::Empty) => std::thread::sleep(ASK_AGAIN),
            outcome => break outcome,
        }
    };
    outcome.ok()?.ok()?;
    let view = readback.get_mapped_range(..).ok()?;
    let mut data = Vec::with_capacity((row * height) as usize);
    for line in view.chunks_exact(padded as usize) {
        data.extend_from_slice(&line[..row as usize]);
    }
    Some(data)
}
