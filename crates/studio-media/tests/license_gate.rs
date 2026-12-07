//! The FFmpeg licence gate (ADR-0013, issue #41). CI fails if the recorded
//! configure line or the libavutil this test links says GPL or nonfree.
//!
//! This is a CI check, not engine behaviour: the engine only logs the licence
//! string and never enforces it, because users may swap in their own libav.

use std::fs;
use std::path::Path;

use studio_media::LicenseKind;
use studio_media::libav;

/// Configure flags that would make the build GPL or nonfree.
const FORBIDDEN: [&str; 2] = ["--enable-gpl", "--enable-nonfree"];

/// The flags in `third_party/ffmpeg/configure.flags`, without comments.
fn recorded_flags() -> Vec<String> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/ffmpeg/configure.flags");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The flags of a configure line as libavutil reports it. configure quotes
/// values with commas or spaces (`--enable-decoder='h264,hevc'`).
fn runtime_flags(configuration: &str) -> Vec<String> {
    configuration
        .replace('\'', "")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn forbidden<'a>(flags: impl IntoIterator<Item = &'a String>) -> Vec<&'a str> {
    flags
        .into_iter()
        .map(String::as_str)
        .filter(|flag| FORBIDDEN.contains(flag))
        .collect()
}

#[test]
fn the_gate_catches_gpl_and_nonfree_flags() {
    let flags = runtime_flags("--prefix=/x --enable-gpl --enable-shared --enable-nonfree");
    assert_eq!(forbidden(&flags), ["--enable-gpl", "--enable-nonfree"]);
}

#[test]
fn recorded_configure_line_enables_neither_gpl_nor_nonfree() {
    let flags = recorded_flags();
    assert!(!flags.is_empty(), "configure.flags records no flags");
    assert_eq!(forbidden(&flags), Vec::<&str>::new());
}

#[test]
fn linked_libavutil_reports_lgpl() {
    let license = libav::build_info().license;
    assert_eq!(
        license.kind(),
        LicenseKind::Lgpl,
        "the linked libavutil reports \"{license}\"; ADR-0013 allows only LGPL"
    );
}

#[test]
fn linked_libavutil_was_configured_without_gpl_or_nonfree() {
    let configuration = libav::build_info().configuration;
    let flags = runtime_flags(&configuration);
    assert_eq!(
        forbidden(&flags),
        Vec::<&str>::new(),
        "configured with: {configuration}"
    );
}

#[test]
fn linked_libavutil_was_built_from_the_recorded_configure_line() {
    let configuration = libav::build_info().configuration;
    let built = runtime_flags(&configuration);
    let missing: Vec<String> = recorded_flags()
        .into_iter()
        .filter(|flag| !built.contains(flag))
        .collect();
    assert!(
        missing.is_empty(),
        "the linked FFmpeg was not built with {missing:?} from configure.flags; \
         rebuild it with third_party/ffmpeg/build.sh. It was configured with: {configuration}"
    );
}
