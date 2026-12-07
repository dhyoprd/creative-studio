# studio-media links an LGPL-only FFmpeg we build ourselves, in process

`studio-media` uses libav in process, dynamically linked against a shared FFmpeg that our CI builds without `--enable-gpl` or `--enable-nonfree`. It is pinned, uses only the components we need, and is built the same way on macOS, Windows and Linux. Editing needs frame-accurate seeking and scrubbing. An FFmpeg subprocess cannot seek inside a running stream, so every scrub would start a new process, and every frame would be copied through a pipe. Dynamic linking to an LGPL build keeps our own code `MIT OR Apache-2.0`. We build FFmpeg ourselves because BtbN's `lgpl-shared` builds do not cover macOS, and because ffmpeg-sidecar's auto-download fetches GPL builds. Rust reaches libav through our own narrow safe wrapper over `ffmpeg-sys-next`. That wrapper covers demux, decode, seek, hardware frames, encode and mux. We do not use the safe API of `ffmpeg-next`, because the crate is in maintenance mode and its minor versions break like major ones.

## Considered Options

- **FFmpeg subprocess for everything** (the research default): licence-clean and isolates crashes, but scrubbing and per-frame pipe copies rule it out for editing.
- **Platform-native decoders plus a subprocess**: four decode backends to maintain, and the CLI is still needed for containers.
- **GStreamer**: licence-equivalent, but hard to install on macOS and Windows, and a second media stack.
- **BtbN builds or user-supplied FFmpeg**: no macOS build, or an unpredictable codec set and poor onboarding.

## Consequences

- CI fails if the build enables gpl or nonfree. `cargo-deny` rejects the `build-*`/static, `build-license-gpl` and `build-license-nonfree` features of `ffmpeg-sys-next`, and it allows WTFPL explicitly.
- Each release publishes the exact FFmpeg source, the configure line and our diff. FFmpeg is credited in the about box and on download pages, and its library names are left unchanged, as FFmpeg's LGPL checklist requires.
- Users may swap in their own libav, as LGPL allows. The licence string is logged and never enforced.
- A separate, optional "external ffmpeg" Export path runs a user-supplied ffmpeg binary as a subprocess, so users can encode with their own GPL build (x264/x265). We never ship or download one.
- Decoding uses hwaccel (VideoToolbox, D3D11VA, VA-API, NVDEC) with automatic software fallback. In v1, decoded frames are downloaded to host memory (ADR-0009).
