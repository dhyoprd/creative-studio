//! A Control Map as an Endpoint is sent it: scaled to the size being made,
//! with nothing cropped.

use crate::asset;
use crate::blobs::{BlobHash, BlobStore};
use crate::compile::CacheKey;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::map_frames::failed;
use crate::media::{
    Frame, FrameRequest, MediaReader, MediaSink, MediaSpec, MediaWriter, PixelFormat, VideoCodec,
    VideoEncoding,
};
use crate::model::Format;
use crate::time::Rational;

/// The bytes of a pixel here: maps are read as RGB.
const PIXEL: usize = 3;

/// What the cache knows the map `of`, brought to `size` and cut to `clip`
/// seconds, by.
pub(crate) fn key(of: &BlobHash, size: Format, clip: Option<Rational>) -> CacheKey {
    let keyed = ("control map", 1, of, size, clip);
    let bytes = serde_json::to_vec(&keyed).expect("the keyed fields always serialise");
    CacheKey(BlobHash::of(&bytes))
}

/// The still `map`, whose blob is in `blobs`, at `size`, ingested there. One
/// of another shape is as large as fits, in the middle. Around it is black,
/// which says the same in every kind of map: far away, nobody and no edge.
pub(crate) fn scaled_still(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    map: &MediaRef,
    size: Format,
) -> Result<MediaRef, ExecError> {
    let request = FrameRequest {
        max_size: Some((size.width(), size.height())),
        ..FrameRequest::new(PixelFormat::Rgb8)
    };
    let mut frames = reader
        .open(&blobs.path(&map.blob), request)
        .map_err(failed("open the Control Map"))?;
    let frame = frames
        .next_frame()
        .map_err(failed("decode the Control Map"))?;
    let frame = frame.ok_or_else(|| ExecError::failed("the Control Map has no picture"))?;
    // Dropped with everything in it, however this ends.
    let workspace = blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join("map.png");
    writer
        .write_still(&file, &on_black(frame, size))
        .map_err(failed("write the Control Map"))?;
    let ingested = asset::ingest(blobs, reader, &file).map_err(failed("ingest the Control Map"))?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}

/// Whether a video map has a Frame that starts once a clip of `clip` seconds
/// is over. Lengths are rounded, so half a Frame more is not one.
pub(crate) fn goes_past(map: &MediaSpec, clip: Rational) -> bool {
    let MediaSpec::Video(video) = map else {
        return false;
    };
    let half = video.frame_rate.checked_mul(Rational::whole(2));
    let half = half.and_then(Rational::recip).unwrap_or(Rational::ZERO);
    let over = clip.checked_add(half);
    over.is_some_and(|over| video.duration > over)
}

/// The video `map`, as [`scaled_still`] scales a still, up to `clip` seconds.
/// Its Frames start when they did, and the last of them shows until the end.
pub(crate) fn scaled_video(
    blobs: &BlobStore,
    reader: &dyn MediaReader,
    writer: &dyn MediaWriter,
    map: &MediaRef,
    size: Format,
    clip: Rational,
    supervisor: &dyn Supervisor,
) -> Result<MediaRef, ExecError> {
    let MediaSpec::Video(video) = &map.spec else {
        return Err(ExecError::failed("the Control Map is no video"));
    };
    let request = FrameRequest {
        max_size: Some((size.width(), size.height())),
        ..FrameRequest::new(PixelFormat::Rgb8)
    };
    let mut frames = reader
        .open(&blobs.path(&map.blob), request)
        .map_err(failed("open the Control Map"))?;
    // Dropped with everything in it, however this ends.
    let workspace = blobs.workspace().map_err(failed("make a workspace"))?;
    let file = workspace.path().join("map.mkv");
    let mut sink: Option<Box<dyn MediaSink>> = None;
    while let Some(frame) = frames
        .next_frame()
        .map_err(failed("decode the Control Map"))?
    {
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        if frame.pts >= clip {
            break;
        }
        let frame = on_black(frame, size);
        let sink = match &mut sink {
            Some(sink) => sink,
            None => {
                let encoding = VideoEncoding {
                    codec: VideoCodec::Ffv1,
                    width: frame.width,
                    height: frame.height,
                    frame_rate: video.frame_rate,
                    format: frame.format,
                    color: frame.color,
                };
                let created = writer.create_timed(&file, &encoding, clip);
                sink.insert(created.map_err(failed("write the Control Map"))?)
            }
        };
        sink.write_frame(&frame)
            .map_err(failed("write the Control Map"))?;
    }
    sink.ok_or_else(|| ExecError::failed("the Control Map has no Frames"))?
        .finish()
        .map_err(failed("write the Control Map"))?;
    let ingested = asset::ingest(blobs, reader, &file).map_err(failed("ingest the Control Map"))?;
    Ok(MediaRef {
        blob: ingested.blob,
        spec: ingested.spec,
    })
}

/// An RGB `frame`, no larger than `size`, brought to that size: as large as
/// fits, in the middle of black.
pub(crate) fn on_black(frame: Frame, size: Format) -> Frame {
    let (width, height) = (size.width(), size.height());
    if (frame.width, frame.height) == (width, height) {
        return frame;
    }
    // Whoever scaled it down to fit rounded in its own way.
    let frame = match frame.width == width || frame.height == height {
        true => frame,
        false => {
            let (width, height) = largest_inside((frame.width, frame.height), (width, height));
            enlarged(&frame, width, height)
        }
    };
    let line = |pixels: u32| pixels as usize * PIXEL;
    let mut data = vec![0; line(width) * height as usize];
    let left = line((width - frame.width) / 2);
    let top = ((height - frame.height) / 2) as usize;
    let into = data.chunks_exact_mut(line(width)).skip(top);
    for (into, from) in into.zip(frame.data.chunks_exact(line(frame.width))) {
        into[left..left + from.len()].copy_from_slice(from);
    }
    Frame {
        width,
        height,
        data,
        ..frame
    }
}

/// The largest size inside `limit` with the shape of `of`.
fn largest_inside(of: (u32, u32), limit: (u32, u32)) -> (u32, u32) {
    let [w, h, most_w, most_h] = [of.0, of.1, limit.0, limit.1].map(u64::from);
    let rounded = |side: u64, by: u64, most: u64| ((side * by + most / 2) / most).max(1) as u32;
    if w * most_h >= h * most_w {
        (limit.0, rounded(h, most_w, w).min(limit.1))
    } else {
        (rounded(w, most_h, h).min(limit.0), limit.1)
    }
}

/// An RGB `frame` at a larger size, each pixel mixed of the four nearest.
fn enlarged(frame: &Frame, width: u32, height: u32) -> Frame {
    let across = nearest_two(frame.width, width);
    let down = nearest_two(frame.height, height);
    let line = frame.width as usize * PIXEL;
    let mut data = Vec::with_capacity(width as usize * height as usize * PIXEL);
    for &(above, below, lower) in &down {
        let (above, below) = (&frame.data[above * line..], &frame.data[below * line..]);
        for &(left, right, further) in &across {
            for channel in 0..PIXEL {
                let mix = |line: &[u8]| {
                    let at = |pixel: usize| f32::from(line[pixel * PIXEL + channel]);
                    at(left) + (at(right) - at(left)) * further
                };
                let (above, below) = (mix(above), mix(below));
                data.push((above + (below - above) * lower).round() as u8);
            }
        }
    }
    Frame {
        width,
        height,
        data,
        ..frame.clone()
    }
}

/// For each of `to` pixels along a side, the two of `from` around its middle
/// and how far it is from the first to the second.
fn nearest_two(from: u32, to: u32) -> Vec<(usize, usize, f32)> {
    let last = from as usize - 1;
    let step = from as f32 / to as f32;
    let positions = (0..to).map(|i| ((i as f32 + 0.5) * step - 0.5).clamp(0.0, last as f32));
    positions
        .map(|at| {
            let first = at as usize;
            (first, (first + 1).min(last), at - first as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{ColorMeta, ColorRange, YuvMatrix};

    /// A picture of these greys, `width` of them to a line.
    fn greys(width: u32, greys: &[u8]) -> Frame {
        Frame {
            pts: Rational::ZERO,
            width,
            height: greys.len() as u32 / width,
            format: PixelFormat::Rgb8,
            color: ColorMeta {
                matrix: YuvMatrix::Bt601,
                range: ColorRange::Full,
            },
            data: greys.iter().flat_map(|&grey| [grey; PIXEL]).collect(),
        }
    }

    fn size(width: u32, height: u32) -> Format {
        Format::new(width, height).unwrap()
    }

    #[test]
    fn a_map_of_the_size_made_is_left_alone() {
        let map = greys(2, &[1, 2, 3, 4]);
        assert_eq!(on_black(map.clone(), size(2, 2)), map);
    }

    #[test]
    fn a_map_of_another_shape_is_whole_and_in_the_middle() {
        let wide = on_black(greys(4, &[9; 8]), size(4, 4));
        let bar = [0; 4];
        let whole = [9; 8];
        assert_eq!(wide, greys(4, &[&bar[..], &whole, &bar].concat()));

        let tall = on_black(greys(1, &[7, 8, 9]), size(3, 3));
        assert_eq!(tall, greys(3, &[0, 7, 0, 0, 8, 0, 0, 9, 0]));
    }

    #[test]
    fn a_small_map_grows_smoothly_to_the_size_made() {
        let grown = on_black(greys(2, &[0, 100, 0, 100]), size(4, 4));
        assert_eq!(grown, greys(4, &[0, 25, 75, 100].repeat(4)));

        assert_eq!(largest_inside((2, 1), (8, 8)), (8, 4));
        assert_eq!(largest_inside((1, 2), (8, 8)), (4, 8));
        assert_eq!(largest_inside((1000, 1), (8, 8)), (8, 1));
    }

    #[test]
    fn a_video_goes_past_a_clip_by_a_frame_and_not_by_rounding() {
        let of = |millis| {
            MediaSpec::Video(crate::media::VideoSpec {
                width: 2,
                height: 2,
                codec: "ffv1".to_owned(),
                frame_rate: Rational::whole(25),
                frames: 1,
                duration: Rational::new(millis, 1000).unwrap(),
            })
        };
        let past = [900, 1000, 1001, 1040, 2000];
        let past = past.map(|millis| goes_past(&of(millis), Rational::whole(1)));
        assert_eq!(past, [false, false, false, true, true]);
    }

    #[test]
    fn a_key_tells_maps_and_sizes_apart() {
        let (one, other) = (BlobHash::of(b"one"), BlobHash::of(b"other"));
        let still = key(&one, size(2, 2), None);
        assert_ne!(still, key(&other, size(2, 2), None));
        assert_ne!(still, key(&one, size(2, 4), None));
        let cut = |seconds| key(&one, size(2, 2), Some(Rational::whole(seconds)));
        assert_ne!(cut(1), cut(2));
    }
}
