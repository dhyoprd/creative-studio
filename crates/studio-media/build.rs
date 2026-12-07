//! Makes the FFmpeg shared libraries loadable by `cargo run` and `cargo test`.
//!
//! `ffmpeg-sys-next` links against the libraries in `$FFMPEG_DIR`, but at run
//! time the loader must find them too. Cargo adds a build script's
//! `rustc-link-search` paths to the dynamic library search path (`PATH`,
//! `LD_LIBRARY_PATH` or `DYLD_FALLBACK_LIBRARY_PATH`) of every binary it runs,
//! but only paths inside the target directory. So copy the shared libraries
//! into `OUT_DIR` and name that folder. Packaging for release (M13) bundles
//! them next to the app instead.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=FFMPEG_DIR");
    // Without FFMPEG_DIR, ffmpeg-sys-next finds FFmpeg through pkg-config or
    // vcpkg, whose libraries are already on the loader's search path.
    let Some(ffmpeg_dir) = env::var_os("FFMPEG_DIR").map(PathBuf::from) else {
        return;
    };

    let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let from = ffmpeg_dir.join(if windows { "bin" } else { "lib" });
    let to = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("libav");
    println!("cargo::rerun-if-changed={}", from.display());

    if let Err(error) = copy_shared_libraries(&from, &to) {
        panic!(
            "studio-media: cannot copy the FFmpeg shared libraries from {}: {error}. \
             Run third_party/ffmpeg/fetch.sh or third_party/ffmpeg/build.sh, \
             or point FFMPEG_DIR at an FFmpeg install.",
            from.display()
        );
    }
    println!("cargo::rustc-link-search=native={}", to.display());
}

fn copy_shared_libraries(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        fs::remove_dir_all(to)?;
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_shared_library(name_str) {
            continue;
        }
        let target = to.join(&name);
        if file_type.is_symlink() {
            copy_symlink(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// `libavcodec.so.62`, `libavcodec.62.dylib`, `avcodec-62.dll` and the
/// unversioned names beside them.
fn is_shared_library(name: &str) -> bool {
    name.ends_with(".dll")
        || name.ends_with(".dylib")
        || name.ends_with(".so")
        || name.contains(".so.")
}

/// Keeps `libavcodec.so -> libavcodec.so.62.x.y` a link instead of a second
/// copy of the library.
#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(not(unix))]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to).map(drop)
}
