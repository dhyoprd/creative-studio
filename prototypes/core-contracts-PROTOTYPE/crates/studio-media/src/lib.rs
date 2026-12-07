//! PROTOTYPE studio-media: the one place media is decoded/encoded (ADR-0015).
//! Implements core's MediaReader/MediaWriter over the blob store. The "container"
//! is a fake: a JSON header line + raw RGB8 frames, standing in for libav.
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use studio_core::err;
use studio_core::media::*;
use studio_core::tensor::*;
use studio_core::time::*;
use studio_core::Result;

#[derive(Serialize, Deserialize)]
struct Header {
    w: u32,
    h: u32,
    rate: (i64, u32),
    frames: u32,
    kind: MediaKind,
}

pub struct Media {
    pub blobs: Arc<dyn BlobStore>,
}

fn parse(bytes: &[u8]) -> Result<(Header, &[u8])> {
    let nl = bytes.iter().position(|b| *b == b'\n').ok_or(studio_core::Error("not media".into()))?;
    let h: Header = serde_json::from_slice(&bytes[..nl]).map_err(|e| studio_core::Error(e.to_string()))?;
    Ok((h, &bytes[nl + 1..]))
}

impl MediaReader for Media {
    fn probe(&self, m: &MediaRef) -> Result<MediaSpec> {
        let bytes = self.blobs.get(&m.blob).ok_or(studio_core::Error("missing blob".into()))?;
        let (h, _) = parse(&bytes)?;
        Ok(MediaSpec { kind: h.kind, width: h.w, height: h.h, rate: EditRate(Rational::new(h.rate.0, h.rate.1)), frames: h.frames })
    }

    fn open(&self, m: &MediaRef, req: FrameRequest) -> Result<Box<dyn FrameStream>> {
        let bytes = self.blobs.get(&m.blob).ok_or(studio_core::Error("missing blob".into()))?;
        let (h, body) = parse(&bytes)?;
        Ok(Box::new(Stream { body: body.to_vec(), h, i: 0, req }))
    }
}

struct Stream {
    body: Vec<u8>,
    h: Header,
    i: u32,
    req: FrameRequest,
}

impl FrameStream for Stream {
    fn next_frame(&mut self) -> Result<Option<Frame>> {
        if self.i >= self.h.frames {
            return Ok(None);
        }
        let n = (self.h.w * self.h.h * 3) as usize;
        let src = &self.body[self.i as usize * n..(self.i as usize + 1) * n];
        // "swscale": consumer picks the format. NV12 for the compositor, RGB for ML.
        let (data, shape) = match self.req.format {
            PixelFormat::Rgb8 => (src.to_vec(), vec![self.h.h as usize, self.h.w as usize, 3]),
            PixelFormat::Nv12 => (src[..n / 2].to_vec(), vec![n / 2]),
            f => return err(format!("studio-media cannot produce {f:?}; render converts on GPU")),
        };
        let rate = EditRate(Rational::new(self.h.rate.0, self.h.rate.1));
        let f = Frame {
            pts: rate.frame_time(self.i as i64),
            width: self.h.w,
            height: self.h.h,
            format: self.req.format,
            color: ColorMeta { primaries: "bt709", transfer: "bt709" },
            data: TensorHandle::host(data, DType::U8, shape),
        };
        self.i += 1;
        Ok(Some(f))
    }
    fn seek(&mut self, t: Rational) -> Result<()> {
        // nearest keyframe then decode forward (every frame is a keyframe here)
        let rate = Rational::new(self.h.rate.0, self.h.rate.1);
        self.i = (t.to_f64_lossy() * rate.to_f64_lossy()).floor() as u32;
        Ok(())
    }
}

impl MediaWriter for Media {
    fn create(&self, spec: MediaSpec) -> Result<Box<dyn MediaSink>> {
        Ok(Box::new(Sink { spec, frames: vec![], blobs: self.blobs.clone() }))
    }
}

struct Sink {
    spec: MediaSpec,
    frames: Vec<u8>,
    blobs: Arc<dyn BlobStore>,
}

impl MediaSink for Sink {
    fn write_frame(&mut self, f: &Frame) -> Result<()> {
        // studio-media never touches device memory: the producer stages first.
        let Some(bytes) = f.data.host_bytes() else {
            return err(format!("MediaSink got a {:?} Frame; stage to host first", f.data.device));
        };
        let n = (self.spec.width * self.spec.height * 3) as usize;
        let mut px = bytes.to_vec();
        px.resize(n, 0); // spike: "encode" anything to RGB8
        self.frames.extend(px);
        Ok(())
    }
    fn finish(self: Box<Self>) -> Result<MediaRef> {
        let count = (self.frames.len() / (self.spec.width * self.spec.height * 3) as usize) as u32;
        let h = Header { w: self.spec.width, h: self.spec.height, rate: (self.spec.rate.0.num, self.spec.rate.0.den), frames: count, kind: self.spec.kind };
        let mut out = serde_json::to_vec(&h).unwrap();
        out.push(b'\n');
        out.extend(self.frames);
        Ok(MediaRef { blob: self.blobs.put(out), kind: self.spec.kind, range: None })
    }
}

/// Test fixture: the bytes an import (or a Provider download) would bring in.
pub fn fake_container(w: u32, h: u32, frames: u32, seed: u8) -> Vec<u8> {
    let hd = Header { w, h, rate: (24, 1), frames, kind: MediaKind::Video };
    let mut out = serde_json::to_vec(&hd).unwrap();
    out.push(b'\n');
    out.extend((0..w * h * 3 * frames).map(|i| (i as u8).wrapping_mul(seed)));
    out
}
