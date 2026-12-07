# Our diff to FFmpeg

`build.sh` applies every `*.patch` file in this folder, in name order, to the
pinned FFmpeg source with `patch -p1` before configuring it. ADR-0013 makes us
publish this diff with each release.

There are no patches yet: we build upstream FFmpeg unchanged.
