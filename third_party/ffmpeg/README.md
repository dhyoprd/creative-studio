# FFmpeg

`studio-media` decodes and encodes media through FFmpeg's libraries (libav),
linked dynamically and in process. We build FFmpeg ourselves as an LGPL-only,
shared build, the same way on macOS, Linux and Windows
([ADR-0013](../../docs/adr/0013-in-process-lgpl-ffmpeg-we-build-ourselves.md)).
Linking an LGPL build dynamically keeps our own code `MIT OR Apache-2.0`.

## What is recorded here

| File | What it pins |
| --- | --- |
| [`versions.env`](versions.env) | FFmpeg's source version, plus dav1d, libvpx, SVT-AV1 and Opus, each with its URL and SHA-256 |
| [`configure.flags`](configure.flags) | The configure flags every OS shares. `build.sh` adds the prefix and a few per-OS flags |
| [`patches/`](patches/) | Our diff to FFmpeg. It is empty: we build upstream unchanged |
| [`build.sh`](build.sh) | The build itself, run by CI and by developers. It adds the per-OS configure flags: `--install-name-dir=@rpath` on macOS and `--extra-ldflags=-static` on Windows |
| [`fetch.sh`](fetch.sh) | Downloads CI's build instead of building it |

Each build also writes `share/ffmpeg-build.txt`, which lists the sources and
the full configure line, and `share/licenses/`, which holds the licence texts
that ship with the binaries. M13 publishes these with each release.

The build contains only what the engine needs:

- demuxers, parsers and decoders for common image, video and audio imports
- the decoders of OpenEXR and Radiance HDR pictures, which get a whole file at once
- the Matroska, WebM and WAV muxers
- FFV1, MJPEG, 16-bit and 32-bit float PCM, swscale and swresample
- SVT-AV1 for AV1 encoding, dav1d for AV1 decoding, and libvpx for VP9 encoding and decoding
- libopus for Opus encoding. There is no AAC encoder (ADR-0014)

dav1d, libvpx, SVT-AV1 and Opus are BSD-licensed. They are built as static libraries
and linked into the FFmpeg shared libraries, so the install folder is all that
`studio-media` needs at run time.

## Getting FFmpeg as a developer

`.cargo/config.toml` points `FFMPEG_DIR` at `third_party/ffmpeg/dist`, so
either of these is enough before `cargo build`:

```sh
third_party/ffmpeg/fetch.sh   # download CI's build for your OS (needs gh)
third_party/ffmpeg/build.sh   # or build it yourself
```

Run `fetch.sh` again after pulling a change to the build. With an older one the
engine still links, says "this engine has no ... encoder" where it needs a new
part, and the licence gate's test names the flags that are missing.

CI builds for macOS on Apple silicon, Linux x64 and Windows x64. To build on
another machine, or after changing a pin, run `build.sh`. It needs a C
compiler, make, pkg-config, nasm, meson, ninja, cmake, curl, patch and perl:

- macOS: `brew install nasm meson ninja cmake pkgconf`
- Debian/Ubuntu: `sudo apt-get install build-essential nasm meson ninja-build cmake pkg-config zlib1g-dev`
- Windows: an MSYS2 UCRT64 shell with `pacman -S make diffutils patch perl mingw-w64-ucrt-x86_64-{toolchain,nasm,meson,ninja,cmake,pkgconf,zlib}`

To build against another FFmpeg 9.1 install, set `FFMPEG_DIR` yourself. The
engine runs on it, but `studio-media`'s tests expect this build: the licence
gate checks for the flags in `configure.flags`, and the smoke test checks the
exact component set. `studio-media`'s build script copies the shared libraries
into Cargo's output folder, so `cargo run` and `cargo test` find them without
any library path set up.

## The licence gate

ADR-0013 keeps GPL and nonfree code out, and CI enforces this in three places:

1. `build.sh` refuses to build if any flag is `--enable-gpl` or
   `--enable-nonfree`. After configure runs, it also checks that FFmpeg did not
   enable either one.
2. [`crates/studio-media/tests/license_gate.rs`](../../crates/studio-media/tests/license_gate.rs)
   fails if `configure.flags` enables either one, if the linked libavutil
   reports a licence that isn't LGPL, or if libavutil was built without the
   recorded flags.
3. `cargo-deny` rejects the `build`, `static`, `build-license-gpl` and
   `build-license-nonfree` features of `ffmpeg-sys-next` (see `deny.toml`).

The engine only logs the licence string at startup and never enforces it,
because users may swap in their own libav, as the LGPL allows.

## Changing the build

Edit `versions.env`, `configure.flags`, `build.sh` or `patches/`. Any change
to them changes the CI cache key, so the next CI run rebuilds FFmpeg on all
three OSes. Never add `--enable-gpl`, `--enable-nonfree`, or a library that
needs them (x264, x265, fdk-aac, ...). To patch FFmpeg, add a `NNNN-name.patch`
file (applied with `patch -p1`) to `patches/`.
