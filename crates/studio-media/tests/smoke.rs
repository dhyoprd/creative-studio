//! Smoke test: studio-media loads the FFmpeg it was linked against, and that
//! FFmpeg holds every component M1 needs (ADR-0013, issue #41).

use studio_media::libav::{self, Component};

#[test]
fn reports_the_linked_build() {
    let build = libav::build_info();
    assert!(!build.version.is_empty(), "libavutil reported no version");
    assert!(
        !build.license.as_str().is_empty(),
        "libavutil reported no licence"
    );
    assert!(
        build.configuration.contains("--enable-shared"),
        "expected a shared build, got: {}",
        build.configuration
    );
}

#[test]
fn decodes_common_import_formats() {
    for name in [
        "h264",
        "hevc",
        "vp8",
        "vp9",
        "libvpx-vp9",
        "libdav1d",
        "prores",
        "mpeg4",
        "mjpeg",
        "dnxhd",
        "ffv1",
        "png",
        "webp",
        "tiff",
        "bmp",
        "gif",
        "aac",
        "mp3float",
        "opus",
        "vorbis",
        "flac",
        "pcm_s16le",
    ] {
        assert!(
            libav::has(Component::Decoder, name),
            "missing decoder {name}"
        );
    }
}

#[test]
fn demuxes_common_import_formats() {
    for name in [
        "matroska",
        "webm",
        "mov",
        "mp4",
        "avi",
        "mpegts",
        "image2",
        "png_pipe",
        "jpeg_pipe",
        "gif",
        "wav",
        "mp3",
        "flac",
        "ogg",
    ] {
        assert!(
            libav::has(Component::Demuxer, name),
            "missing demuxer {name}"
        );
    }
}

#[test]
fn encodes_ffv1_av1_and_vp9_into_matroska_and_webm() {
    for name in ["ffv1", "libsvtav1", "libvpx-vp9"] {
        assert!(
            libav::has(Component::Encoder, name),
            "missing encoder {name}"
        );
    }
    for name in ["matroska", "webm"] {
        assert!(libav::has(Component::Muxer, name), "missing muxer {name}");
    }
}

#[test]
fn leaves_out_what_m1_does_not_need() {
    assert!(!libav::has(Component::Encoder, "libx264"));
    assert!(!libav::has(Component::Muxer, "mp4"));
    assert!(!libav::has(Component::Decoder, "no-such-decoder"));
}

#[test]
fn scales_between_yuv_and_rgb() {
    assert!(libav::can_scale("yuv420p", "rgba"));
    assert!(libav::can_scale("rgba", "yuv420p"));
    assert!(!libav::can_scale("no-such-format", "rgba"));
}
