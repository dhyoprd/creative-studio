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

# Audio only, each a tone of an exact length: 0.1 s of mono PCM, then the
# kinds of file a Provider or a phone hands over. The MP3 also holds cover
# art, which doesn't make it a video.
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:duration=0.1" -map_metadata -1 -fflags +bitexact tone.wav
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.25" -i quadrants.png \
    -map 0:a -map 1:v -c:a libmp3lame -ac 2 -b:a 64k -c:v copy -disposition:v attached_pic \
    -map_metadata -1 -fflags +bitexact tone-cover.mp3
ffmpeg -y -v error -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.25" \
    -c:a libopus -b:a 32k -map_metadata -1 -fflags +bitexact tone.opus

# The VP9 video above with a sound track, longer than its picture.
ffmpeg -y -v error -i counter-vp9.webm -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1.5" \
    -map 0:v -map 1:a -c:v copy -c:a libopus -b:a 16k -map_metadata -1 -fflags +bitexact \
    counter-sound.webm

# Two frames tagged BT.709, so readers can be checked to pass the matrix on.
ffmpeg -y -v error -f lavfi -i "$(counter 24 2)" \
    -c:v libvpx-vp9 -lossless 1 -colorspace bt709 -color_primaries bt709 -color_trc bt709 \
    -color_range tv -map_metadata -1 -fflags +bitexact \
    bt709.webm

# 3 s of sound that says where it is: a click at 0.1 s and every half second
# after, smooth enough that lossy codecs keep its peak in place, over a quiet
# tone. In each kind of file that pads, rounds and seeks in its own way.
clicks() { # rate
    echo "aevalsrc='0.8*exp(-pow((mod(t+0.15,0.5)-0.25)*4000,2))+0.02*sin(2*PI*330*t)':s=$1:d=3"
}
ffmpeg -y -v error -f lavfi -i "$(clicks 44100)" -c:a flac -map_metadata -1 -fflags +bitexact clicks.flac
ffmpeg -y -v error -f lavfi -i "$(clicks 44100)" -c:a libmp3lame -b:a 48k -map_metadata -1 -fflags +bitexact clicks.mp3
ffmpeg -y -v error -f lavfi -i "$(clicks 48000)" -c:a libopus -b:a 24k -map_metadata -1 -fflags +bitexact clicks.opus

# The same beside a picture that shows a frame every quarter second: in MP4
# with AAC, and in Matroska with sound that starts 0.5 s after the picture and
# 0.25 s before it.
slides="color=black:s=64x48:r=4:d=3"
ffmpeg -y -v error -f lavfi -i "$slides" -f lavfi -i "$(clicks 44100)" \
    -c:v libx264 -g 4 -c:a aac -b:a 48k -map_metadata -1 -fflags +bitexact clicks.mp4
ffmpeg -y -v error -f lavfi -i "$slides" -itsoffset 0.5 -f lavfi -i "$(clicks 48000)" \
    -c:v libvpx-vp9 -g 4 -c:a libopus -b:a 24k -map_metadata -1 -fflags +bitexact clicks-late.webm
ffmpeg -y -v error -itsoffset 0.25 -f lavfi -i "$slides" -f lavfi -i "$(clicks 48000)" \
    -c:v libvpx-vp9 -g 4 -c:a flac -map_metadata -1 -fflags +bitexact clicks-early.mkv

# Matroska again, whose timestamps are milliseconds: Vorbis, which mixes blocks
# of two sizes, and Opus with its second packet and one halfway lost.
ffmpeg -y -v error -f lavfi -i "$slides" -f lavfi -i "$(clicks 44100)" \
    -c:v libvpx-vp9 -g 4 -c:a libvorbis -q:a 0 -map_metadata -1 -fflags +bitexact clicks-vorbis.webm
ffmpeg -y -v error -f lavfi -i "$slides" -f lavfi -i "$(clicks 48000)" \
    -c:v libvpx-vp9 -g 4 -c:a libopus -b:a 24k -bsf:a "noise=drop='eq(n,1)+eq(n,70)'" \
    -map_metadata -1 -fflags +bitexact clicks-lost.webm
