//! Converting pictures to the layout and size a consumer asked for, with
//! swscale (ADR-0015), for decoded video frames and decoded stills alike.

use std::ptr;

use ffmpeg_sys_next as sys;
use libc::c_int;
use studio_core::{ColorMeta, ColorRange, FrameRequest, MediaError, PixelFormat, YuvMatrix};

use super::decode::{Decoder, RawFrame};
use super::error_text;
use crate::size::fit;

/// A converted picture: tightly packed rows in the requested layout.
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) color: ColorMeta,
    pub(crate) data: Vec<u8>,
}

/// Converts pictures for one [`FrameRequest`], reusing its swscale context
/// while the source keeps its size and layout.
pub(crate) struct Converter {
    request: FrameRequest,
    scaler: Option<Scaler>,
}

impl Converter {
    pub(crate) fn new(request: FrameRequest) -> Converter {
        Converter {
            request,
            scaler: None,
        }
    }

    /// Converts a frame `decoder` just returned.
    pub(crate) fn frame(
        &mut self,
        decoder: &Decoder,
        frame: &RawFrame,
    ) -> Result<Picture, MediaError> {
        let raw = frame.get();
        let format = decoder.pixel_format();
        if format as c_int != raw.format {
            return Err(MediaError::Decode {
                reason: "the decoder's pixel format changed mid-stream".to_owned(),
            });
        }
        let source = Source {
            width: raw.width,
            height: raw.height,
            format,
            matrix: yuv_matrix(raw.colorspace),
            full_range: raw.color_range == sys::AVColorRange::AVCOL_RANGE_JPEG,
        };
        self.scaler(source)?
            .run(raw.data.as_ptr().cast(), raw.linesize.as_ptr())
    }

    /// Converts a packed RGBA picture, such as a decoded still.
    pub(crate) fn rgba(
        &mut self,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> Result<Picture, MediaError> {
        let too_large = || MediaError::Unsupported {
            reason: format!("a {width}x{height} picture is too large"),
        };
        let width = c_int::try_from(width).map_err(|_| too_large())?;
        let height = c_int::try_from(height).map_err(|_| too_large())?;
        let stride = width.checked_mul(4).ok_or_else(too_large)?;
        assert_eq!(data.len(), stride as usize * height as usize);
        let source = Source {
            width,
            height,
            format: sys::AVPixelFormat::AV_PIX_FMT_RGBA,
            // An RGB source becomes BT.601 YUV, libav's default.
            matrix: YuvMatrix::Bt601,
            full_range: true,
        };
        let planes = [data.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
        let strides = [stride, 0, 0, 0];
        self.scaler(source)?.run(planes.as_ptr(), strides.as_ptr())
    }

    fn scaler(&mut self, source: Source) -> Result<&mut Scaler, MediaError> {
        if self.scaler.as_ref().is_none_or(|s| s.source != source) {
            self.scaler = None;
            self.scaler = Some(Scaler::new(source, self.request)?);
        }
        Ok(self.scaler.as_mut().expect("just set"))
    }
}

/// What a scaler converts from.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    width: c_int,
    height: c_int,
    format: sys::AVPixelFormat,
    /// The YUV source's matrix, or the one an RGB source is converted to.
    matrix: YuvMatrix,
    full_range: bool,
}

/// The matrix of a frame's colour space. Untagged and rarer spaces are
/// treated as BT.601, as libav does.
fn yuv_matrix(space: sys::AVColorSpace) -> YuvMatrix {
    use sys::AVColorSpace::*;
    match space {
        AVCOL_SPC_BT709 => YuvMatrix::Bt709,
        AVCOL_SPC_BT2020_NCL | AVCOL_SPC_BT2020_CL => YuvMatrix::Bt2020,
        _ => YuvMatrix::Bt601,
    }
}

/// swscale's id for a matrix.
pub(super) fn sws_matrix(matrix: YuvMatrix) -> c_int {
    match matrix {
        YuvMatrix::Bt601 => sys::SWS_CS_ITU601,
        YuvMatrix::Bt709 => sys::SWS_CS_ITU709,
        YuvMatrix::Bt2020 => sys::SWS_CS_BT2020,
    }
}

/// The luma of an RGB pixel by BT.709, in 256ths. Of a grey one it is that grey.
fn brightness(&[red, green, blue]: &[u8; 3]) -> u8 {
    let weighed = 54 * u32::from(red) + 183 * u32::from(green) + 19 * u32::from(blue);
    ((weighed + 128) >> 8) as u8
}

struct Scaler {
    source: Source,
    format: PixelFormat,
    /// Whether what swscale gives is RGB, of which the brightness is asked for.
    /// Its own grey is a step or two off, and not by the same on every machine.
    is_weighed: bool,
    ctx: *mut sys::SwsContext,
    /// swscale's aligned output, packed into a `Vec` after each run.
    out: *mut sys::AVFrame,
}

// SAFETY: a `Scaler` owns its context and frame outright, used by one
// thread at a time through `&mut self`.
unsafe impl Send for Scaler {}

impl Scaler {
    fn new(source: Source, request: FrameRequest) -> Result<Scaler, MediaError> {
        let (width, height) = fit(source.width as u32, source.height as u32, request.max_size);
        // No larger than the source's, which fit.
        let (width, height) = (width as c_int, height as c_int);
        let is_grey = source.format == sys::AVPixelFormat::AV_PIX_FMT_GRAY8 && source.full_range;
        let is_weighed = request.format == PixelFormat::Gray8 && !is_grey;
        let target = match request.format {
            PixelFormat::Gray8 if is_weighed => sys::AVPixelFormat::AV_PIX_FMT_RGB24,
            PixelFormat::Gray8 => sys::AVPixelFormat::AV_PIX_FMT_GRAY8,
            PixelFormat::Rgba8 => sys::AVPixelFormat::AV_PIX_FMT_RGBA,
            PixelFormat::Rgb8 => sys::AVPixelFormat::AV_PIX_FMT_RGB24,
            PixelFormat::Nv12 => sys::AVPixelFormat::AV_PIX_FMT_NV12,
            PixelFormat::P010 => {
                return Err(MediaError::Unsupported {
                    reason: "10-bit P010 frames cannot be decoded yet".to_owned(),
                });
            }
            PixelFormat::RgbaF32 => {
                return Err(MediaError::Unsupported {
                    reason: "only pictures are read in linear light, not video".to_owned(),
                });
            }
        };
        let flags = sys::SwsFlags::SWS_BILINEAR as c_int
            | sys::SwsFlags::SWS_ACCURATE_RND as c_int
            | if is_weighed {
                sys::SwsFlags::SWS_FULL_CHR_H_INT as c_int
            } else {
                0
            };
        // SAFETY: plain values; no filters or parameters.
        let ctx = unsafe {
            sys::sws_getContext(
                source.width,
                source.height,
                source.format,
                width,
                height,
                target,
                flags,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ctx.is_null() {
            return Err(MediaError::Unsupported {
                reason: format!("cannot convert {:?} frames", source.format),
            });
        }
        // SAFETY: plain allocation; null only when out of memory.
        let out = unsafe { sys::av_frame_alloc() };
        assert!(!out.is_null(), "out of memory allocating a frame");
        let scaler = Scaler {
            source,
            format: request.format,
            is_weighed,
            ctx,
            out,
        };
        // SAFETY: `ctx` is a fresh context and the tables are static. The
        // source keeps its own matrix: NV12 output stays in it, limited
        // range, and RGB and grey output is always full range.
        unsafe {
            let table = sys::sws_getCoefficients(sws_matrix(source.matrix));
            sys::sws_setColorspaceDetails(
                ctx,
                table,
                c_int::from(source.full_range),
                table,
                c_int::from(target == sys::AVPixelFormat::AV_PIX_FMT_GRAY8),
                0,
                1 << 16,
                1 << 16,
            );
            (*out).width = width;
            (*out).height = height;
            (*out).format = target as c_int;
        }
        // SAFETY: `out` has its size and format set; 0 picks the alignment.
        let allocated = unsafe { sys::av_frame_get_buffer(out, 0) };
        if allocated < 0 {
            return Err(MediaError::Decode {
                reason: error_text(allocated),
            });
        }
        Ok(scaler)
    }

    /// Converts one picture given as libav plane pointers and strides.
    fn run(
        &mut self,
        planes: *const *const u8,
        strides: *const c_int,
    ) -> Result<Picture, MediaError> {
        // SAFETY: `planes` and `strides` describe a picture of the source's
        // size and layout (callers' contract), and `out` was allocated for
        // the target's.
        let (width, height, rows) = unsafe {
            let out = &*self.out;
            let scaled = sys::sws_scale(
                self.ctx,
                planes,
                strides,
                0,
                self.source.height,
                out.data.as_ptr(),
                out.linesize.as_ptr(),
            );
            if scaled < 0 {
                return Err(MediaError::Decode {
                    reason: error_text(scaled),
                });
            }
            (out.width as usize, out.height as usize, out)
        };
        let format = self.format;
        let mut data = Vec::with_capacity(format.frame_len(width as u32, height as u32));
        let mut pack = |plane: usize, row_bytes: usize, rows_count: usize| {
            let stride = rows.linesize[plane] as usize;
            for row in 0..rows_count {
                // SAFETY: swscale wrote `rows_count` rows of at least
                // `row_bytes` bytes, `stride` apart, into this plane.
                let bytes = unsafe {
                    std::slice::from_raw_parts(rows.data[plane].add(row * stride), row_bytes)
                };
                data.extend_from_slice(bytes);
            }
        };
        match format {
            PixelFormat::Rgba8 => pack(0, width * 4, height),
            PixelFormat::Rgb8 => pack(0, width * 3, height),
            PixelFormat::Gray8 if self.is_weighed => {
                pack(0, width * 3, height);
                data = data.as_chunks().0.iter().map(brightness).collect();
            }
            PixelFormat::Gray8 => pack(0, width, height),
            PixelFormat::P010 | PixelFormat::RgbaF32 => {
                unreachable!("a Scaler is never made for these")
            }
            PixelFormat::Nv12 => {
                pack(0, width, height);
                pack(1, 2 * width.div_ceil(2), height.div_ceil(2));
            }
        }
        let range = match format {
            PixelFormat::Nv12 | PixelFormat::P010 => ColorRange::Limited,
            PixelFormat::Rgba8 | PixelFormat::Rgb8 | PixelFormat::RgbaF32 | PixelFormat::Gray8 => {
                ColorRange::Full
            }
        };
        Ok(Picture {
            width: width as u32,
            height: height as u32,
            color: ColorMeta {
                matrix: self.source.matrix,
                range,
            },
            data,
        })
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        // SAFETY: each was allocated in `new` and is freed once.
        unsafe {
            sys::sws_freeContext(self.ctx);
            sys::av_frame_free(&mut self.out);
        }
    }
}
