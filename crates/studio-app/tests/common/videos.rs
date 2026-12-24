//! Videos made for a test, and one that never ends.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use studio_core::{
    CancelSignal, Frame, FrameRequest, FrameStream, MediaError, MediaReader, MediaSpec,
    MediaWriter, Rational, VideoCodec, VideoEncoding,
};
use studio_media::{Decoding, Reader, Writer};

/// Writes a video of `scenes`, 24 a second.
pub fn film(file: &Path, scenes: Vec<Frame>) {
    let rate = Rational::whole(24);
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: scenes[0].width,
        height: scenes[0].height,
        frame_rate: rate,
        format: scenes[0].format,
        color: scenes[0].color,
    };
    let mut sink = Writer::new().create(file, &encoding).unwrap();
    for (n, mut frame) in scenes.into_iter().enumerate() {
        frame.pts = Rational::new(n as i64, 24).unwrap();
        sink.write_frame(&frame).unwrap();
    }
    sink.finish().unwrap();
}

/// A reader of a video without end, which counts the Frames it was asked for.
/// It has the one after `ready` only once the Job is cancelled.
#[derive(Clone)]
pub struct Endless {
    pub asked: Arc<AtomicUsize>,
    pub ready: usize,
    pub cancel: CancelSignal,
    /// What each Frame shows.
    pub scene: Frame,
}

/// Waits until an [`Endless`] that counts in `asked` was asked for its Frame
/// number `count`. A Job says how far it is before it asks for the next one.
pub async fn until_asked_for(count: usize, asked: &AtomicUsize) {
    let began = Instant::now();
    while asked.load(Ordering::SeqCst) < count {
        assert!(began.elapsed() < Duration::from_secs(60), "never asked");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct EndlessFrames {
    spec: MediaSpec,
    reader: Endless,
}

impl MediaReader for Endless {
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError> {
        Reader::new(Decoding::Software).probe(file)
    }

    fn open(&self, file: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
        Ok(Box::new(EndlessFrames {
            spec: self.probe(file)?,
            reader: self.clone(),
        }))
    }
}

impl FrameStream for EndlessFrames {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, _: Rational) -> Result<(), MediaError> {
        unreachable!("it goes from the first Frame to the last")
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        let n = self.reader.asked.fetch_add(1, Ordering::SeqCst);
        assert!(n <= self.reader.ready, "it was cancelled");
        let began = Instant::now();
        while n == self.reader.ready && !self.reader.cancel.is_cancelled() {
            assert!(began.elapsed() < Duration::from_secs(60), "never cancelled");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pts = Rational::new(n as i64, 24).unwrap();
        Ok(Some(Frame {
            pts,
            ..self.reader.scene.clone()
        }))
    }

    fn frame_at(&mut self, _: Rational) -> Result<Option<Frame>, MediaError> {
        unreachable!("it goes from the first Frame to the last")
    }
}
