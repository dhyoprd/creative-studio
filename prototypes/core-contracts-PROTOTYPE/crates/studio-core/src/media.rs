//! Media crosses the graph by reference; studio-media implements these (ADR-0015).
use crate::ids::BlobHash;
use crate::tensor::{Frame, PixelFormat};
use crate::time::{EditRate, Rational, TimeRange};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
    ImageSequence,
}

/// The edge value for video/audio/images: blob hash + optional rational range.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MediaRef {
    pub blob: BlobHash,
    pub kind: MediaKind,
    pub range: Option<TimeRange>,
}

/// The consumer chooses the Frame format (ADR-0015).
#[derive(Clone, Copy, Debug)]
pub struct FrameRequest {
    pub format: PixelFormat,
    pub max_size: Option<(u32, u32)>,
}

pub trait MediaReader: Send + Sync {
    fn open(&self, media: &MediaRef, req: FrameRequest) -> Result<Box<dyn FrameStream>>;
    fn probe(&self, media: &MediaRef) -> Result<MediaSpec>;
}

pub trait FrameStream: Send {
    fn next_frame(&mut self) -> Result<Option<Frame>>;
    fn seek(&mut self, t: Rational) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MediaSpec {
    pub kind: MediaKind,
    pub width: u32,
    pub height: u32,
    pub rate: EditRate,
    pub frames: u32,
}

pub trait MediaWriter: Send + Sync {
    fn create(&self, spec: MediaSpec) -> Result<Box<dyn MediaSink>>;
}

pub trait MediaSink: Send {
    fn write_frame(&mut self, f: &Frame) -> Result<()>;
    /// Encodes, writes the blob durably, returns its reference.
    fn finish(self: Box<Self>) -> Result<MediaRef>;
}

/// Content-addressed blob store of the open `.studio` bundle (ADR-0007).
/// Byte-exact ingest lives in core; decoding never does.
pub trait BlobStore: Send + Sync {
    fn put(&self, bytes: Vec<u8>) -> BlobHash;
    fn get(&self, h: &BlobHash) -> Option<Vec<u8>>;
}

#[derive(Default)]
pub struct MemBlobStore(Mutex<HashMap<BlobHash, Vec<u8>>>);

impl BlobStore for MemBlobStore {
    fn put(&self, bytes: Vec<u8>) -> BlobHash {
        let h = BlobHash::of(&bytes);
        self.0.lock().unwrap().entry(h).or_insert(bytes);
        h
    }
    fn get(&self, h: &BlobHash) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(h).cloned()
    }
}
