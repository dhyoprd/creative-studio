#!/usr/bin/env bash
# Regenerates the MediaReader contract suite's fixtures. They are checked in,
# so this only needs a full ffmpeg (with libx264) on the machine that changes
# them; CI never runs it.
#
# Every video frame is flat grey, with luma 16 + 7 * its frame index, so a
# test can tell which frame it decoded even after lossy compression.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

counter() { # rate frames
    echo "color=black:s=64x48:r=$1:d=10,geq=lum='16+7*N':cb=128:cr=128,trim=end_frame=$2,format=yuv420p"
}

# H.264 in MP4 at 30000/1001 with B-frames and a keyframe every 12 frames:
# exact rational timestamps, reordered decoding and real seeks.
ffmpeg -y -v error -f lavfi -i "$(counter 30000/1001 30)" \
    -c:v libx264 -preset veryfast -bf 2 -g 12 -keyint_min 12 -sc_threshold 0 -crf 1 \
    -video_track_timescale 30000 -movflags +faststart -map_metadata -1 -fflags +bitexact \
    counter-h264.mp4

# VP9 in WebM at 24 fps with a keyframe every 8 frames. WebM rounds
# timestamps to milliseconds.
ffmpeg -y -v error -f lavfi -i "$(counter 24 24)" \
    -c:v libvpx-vp9 -g 8 -lossless 1 -map_metadata -1 -fflags +bitexact \
    counter-vp9.webm

# A 64x48 still with a quadrant per colour: red, green / blue, white.
ffmpeg -y -v error -f lavfi -i "color=red:s=32x24,format=rgb24[a];color=lime:s=32x24,format=rgb24[b];color=blue:s=32x24,format=rgb24[c];color=white:s=32x24,format=rgb24[d];[a][b]hstack[t];[c][d]hstack[u];[t][u]vstack" \
    -frames:v 1 -map_metadata -1 -fflags +bitexact quadrants.png
ffmpeg -y -v error -i quadrants.png -q:v 2 -map_metadata -1 -fflags +bitexact quadrants.jpg

# Audio only: not an image or a video.
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:duration=0.1" -map_metadata -1 -fflags +bitexact tone.wav

# Two frames tagged BT.709, so readers can be checked to pass the matrix on.
ffmpeg -y -v error -f lavfi -i "$(counter 24 2)" \
    -c:v libvpx-vp9 -lossless 1 -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
    -color_range tv -map_metadata -1 -fflags +bitexact \
    bt709.webm
