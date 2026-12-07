# Patent-encumbered codecs are encoded only by OS or hardware encoders

Copyright and patents are separate questions. An LGPL FFmpeg settles copyright, but H.264, HEVC and AAC remain patent-encumbered. So our binaries ship no software encoder for those codecs, apart from FFmpeg's built-in `aac` encoder as a fallback. H.264 and HEVC are encoded only by the platform's encoders: VideoToolbox, Media Foundation, NVENC or VA-API. The OS or GPU vendor holds the licences for those. The software H.264 fallback is Cisco's OpenH264 binary, downloaded at runtime, because Cisco's patent licence covers only its own binary and not one built from source. HEVC has no software fallback. AAC uses AudioToolbox or Media Foundation where present, and FFmpeg's native `aac` otherwise. AV1, VP9 and Opus are royalty-free and first-class. We do ship FFmpeg's built-in decoders, following the precedent of Blender, OBS and Kdenlive. This is an engineering posture, not legal advice, and it needs legal review before any commercial distribution.

## Considered Options

- **Royalty-free codecs only**: the least patent exposure, but no MP4 deliverable that social platforms accept without a user-supplied encoder.
- **FFmpeg's native encoders for everything**: the simplest, but the most patent exposure for encoders we redistribute.

## Consequences

- v1 Export formats are MP4 (H.264, or HEVC where a platform encoder exists, with AAC), WebM or MKV (AV1 via SVT-AV1, rav1e or hardware; VP9; Opus), and PNG or OpenEXR image sequences with WAV. ProRes is post-v1.
- On a machine with no H.264 hardware encoder where the user declines the OpenH264 download, MP4 Export is not offered. AV1 or WebM remains.
- x264 and x265 are reachable only through the user-supplied "external ffmpeg" path (ADR-0013).
