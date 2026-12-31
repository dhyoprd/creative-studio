#!/usr/bin/env bash
# Builds the pinned, LGPL-only, shared FFmpeg that studio-media links (ADR-0013).
#
#   third_party/ffmpeg/build.sh [--prefix DIR] [--work DIR]
#
# --prefix  where FFmpeg is installed (default: third_party/ffmpeg/dist), the
#           folder FFMPEG_DIR points at
# --work    where sources are downloaded and built (default: third_party/ffmpeg/.build)
#
# CI runs this same script on macOS, Linux and Windows. On Windows it runs in
# an MSYS2 UCRT64 shell. It needs a C compiler, make, pkg-config, nasm, meson,
# ninja, cmake, curl, patch and perl. dav1d, libvpx, SVT-AV1 and Opus are built from pinned
# sources as static libraries and linked into the FFmpeg shared libraries, so
# the install prefix holds everything studio-media needs at run time.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
prefix=$here/dist
work=$here/.build

# Prints the comment block at the top of this file.
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

while [ $# -gt 0 ]; do
    case $1 in
        --prefix) prefix=$2; shift 2 ;;
        --work) work=$2; shift 2 ;;
        -h | --help) usage; exit 0 ;;
        *) echo "build.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
done

# shellcheck source=versions.env
. "$here/versions.env"

case $(uname -s) in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    MINGW* | MSYS* | CYGWIN*) os=windows ;;
    *) echo "build.sh: unsupported OS: $(uname -s)" >&2; exit 1 ;;
esac
arch=$(uname -m)

# make install overwrites the prefix, so it must be empty or an earlier build.
if [ -d "$prefix" ] && [ -n "$(ls -A "$prefix")" ] && [ ! -f "$prefix/share/ffmpeg-build.txt" ]; then
    echo "build.sh: $prefix is not empty and holds no earlier FFmpeg build; choose another --prefix" >&2
    exit 1
fi

mkdir -p "$prefix" "$work"
prefix=$(cd "$prefix" && pwd)
work=$(cd "$work" && pwd)
deps=$work/deps
src=$work/src

if [ "$os" = macos ]; then
    jobs=$(sysctl -n hw.ncpu)
    export MACOSX_DEPLOYMENT_TARGET
else
    jobs=$(nproc)
fi

log() { printf '\n==> %s\n' "$*"; }

sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

# fetch NAME URL SHA256: download and unpack a pinned source tarball into
# $src/NAME, refusing it if its checksum doesn't match.
fetch() {
    local name=$1 url=$2 want=$3
    local archive=$work/downloads/${url##*/}
    mkdir -p "$work/downloads"
    if [ ! -f "$archive" ] || [ "$(sha256 "$archive")" != "$want" ]; then
        log "Downloading $url"
        curl -fsSL --retry 3 -o "$archive" "$url"
    fi
    local got
    got=$(sha256 "$archive")
    if [ "$got" != "$want" ]; then
        echo "build.sh: checksum mismatch for $url: expected $want, got $got" >&2
        exit 1
    fi
    rm -rf "${src:?}/$name"
    mkdir -p "$src/$name"
    tar -xf "$archive" -C "$src/$name" --strip-components=1
}

# ADR-0013: refuse any flag that enables GPL or nonfree code before building.
check_flags() {
    local flag bad=0
    for flag in "$@"; do
        case $flag in
            --enable-gpl | --enable-nonfree)
                echo "build.sh: $flag is forbidden: the FFmpeg build must stay LGPL-only (ADR-0013)" >&2
                bad=1
                ;;
        esac
    done
    [ "$bad" = 0 ] || exit 1
}

# The shared flags from configure.flags, without comments or blank lines.
flags=()
while IFS= read -r line; do
    line=${line%%#*}
    line=$(printf '%s' "$line" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
    [ -n "$line" ] && flags+=("$line")
done <"$here/configure.flags"

# Per-OS flags.
case $os in
    macos)
        # Dylibs are found through the loading binary's rpath (or the dynamic
        # library search path), so the install folder can move.
        flags+=(--install-name-dir=@rpath)
        ;;
    windows)
        # Link the MinGW runtime, zlib and winpthreads into the DLLs, so they
        # depend only on DLLs that ship with Windows.
        flags+=(--extra-ldflags=-static)
        ;;
esac

check_flags "${flags[@]}"

export PKG_CONFIG_PATH=$deps/lib/pkgconfig

build_dav1d() {
    log "dav1d $DAV1D_VERSION"
    fetch dav1d "$DAV1D_URL" "$DAV1D_SHA256"
    meson setup "$work/build/dav1d" "$src/dav1d" --wipe \
        --prefix="$deps" --libdir=lib --buildtype=release \
        --default-library=static -Db_staticpic=true \
        -Denable_tools=false -Denable_tests=false -Denable_examples=false
    ninja -C "$work/build/dav1d" install
}

build_libvpx() {
    log "libvpx $LIBVPX_VERSION"
    fetch libvpx "$LIBVPX_URL" "$LIBVPX_SHA256"
    local args=(
        --prefix="$deps" --libdir="$deps/lib"
        --enable-static --disable-shared --enable-pic
        --disable-examples --disable-tools --disable-docs --disable-unit-tests
        --enable-vp9 --disable-vp8 --enable-vp9-highbitdepth
    )
    case $os in
        macos) args+=(--target="$arch-darwin20-gcc") ;;
        windows) args+=(--target=x86_64-win64-gcc) ;;
    esac
    case $arch in
        x86_64 | amd64) args+=(--as=nasm) ;;
    esac
    rm -rf "$work/build/libvpx"
    mkdir -p "$work/build/libvpx"
    (cd "$work/build/libvpx" && "$src/libvpx/configure" "${args[@]}" && make -j"$jobs" && make install)
}

build_svtav1() {
    log "SVT-AV1 $SVTAV1_VERSION"
    fetch svtav1 "$SVTAV1_URL" "$SVTAV1_SHA256"
    rm -rf "$work/build/svtav1"
    cmake -S "$src/svtav1" -B "$work/build/svtav1" -G Ninja \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$deps" -DCMAKE_INSTALL_LIBDIR=lib \
        -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DBUILD_SHARED_LIBS=OFF -DBUILD_APPS=OFF -DBUILD_TESTING=OFF
    cmake --build "$work/build/svtav1" --parallel "$jobs"
    cmake --install "$work/build/svtav1"
}

build_opus() {
    log "Opus $OPUS_VERSION"
    fetch opus "$OPUS_URL" "$OPUS_SHA256"
    rm -rf "$work/build/opus"
    cmake -S "$src/opus" -B "$work/build/opus" -G Ninja \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$deps" -DCMAKE_INSTALL_LIBDIR=lib \
        -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
        -DOPUS_BUILD_SHARED_LIBRARY=OFF -DOPUS_BUILD_PROGRAMS=OFF -DOPUS_BUILD_TESTING=OFF
    cmake --build "$work/build/opus" --parallel "$jobs"
    cmake --install "$work/build/opus"
}

build_ffmpeg() {
    log "FFmpeg $FFMPEG_VERSION"
    fetch ffmpeg "$FFMPEG_URL" "$FFMPEG_SHA256"
    local p
    for p in "$here"/patches/*.patch; do
        [ -e "$p" ] || continue
        log "Applying ${p##*/}"
        patch -d "$src/ffmpeg" -p1 --forward <"$p"
    done

    local build=$work/build/ffmpeg
    rm -rf "$build"
    mkdir -p "$build"
    (cd "$build" && "$src/ffmpeg/configure" --prefix="$prefix" --pkg-config-flags=--static "${flags[@]}")

    # Belt and braces: what configure decided, not only what we asked for.
    if ! grep -q '^#define CONFIG_GPL 0$' "$build/config.h" || ! grep -q '^#define CONFIG_NONFREE 0$' "$build/config.h"; then
        echo "build.sh: configure enabled gpl or nonfree code (ADR-0013)" >&2
        exit 1
    fi

    make -C "$build" -j"$jobs"
    # The prefix is empty or an earlier build (checked above).
    rm -rf "${prefix:?}"/{bin,include,lib,share}
    make -C "$build" install
}

build_dav1d
build_libvpx
build_svtav1
build_opus
build_ffmpeg

if [ "$os" = windows ]; then
    # FFmpeg puts the MSVC import libraries (avcodec.lib, ...) next to the
    # DLLs. ffmpeg-sys-next looks for them in lib/.
    cp "$prefix"/bin/*.lib "$prefix/lib/"
fi

# Licence texts that must travel with the binaries, and how they were built.
lic=$prefix/share/licenses
mkdir -p "$lic"/{ffmpeg,dav1d,libvpx,svt-av1,opus}
cp "$src/ffmpeg/COPYING.LGPLv2.1" "$src/ffmpeg/LICENSE.md" "$lic/ffmpeg/"
cp "$src/dav1d/COPYING" "$lic/dav1d/"
cp "$src/libvpx/LICENSE" "$src/libvpx/PATENTS" "$lic/libvpx/"
cp "$src/svtav1/LICENSE.md" "$src/svtav1/PATENTS.md" "$lic/svt-av1/"
cp "$src/opus/COPYING" "$lic/opus/"

info=$prefix/share/ffmpeg-build.txt
{
    echo "FFmpeg $FFMPEG_VERSION ($FFMPEG_URL, sha256 $FFMPEG_SHA256)"
    echo "dav1d $DAV1D_VERSION ($DAV1D_URL, sha256 $DAV1D_SHA256)"
    echo "libvpx $LIBVPX_VERSION ($LIBVPX_URL, sha256 $LIBVPX_SHA256)"
    echo "SVT-AV1 $SVTAV1_VERSION ($SVTAV1_URL, sha256 $SVTAV1_SHA256)"
    echo "Opus $OPUS_VERSION ($OPUS_URL, sha256 $OPUS_SHA256)"
    echo "Built on $os $arch"
    echo
    echo "configure $(grep -m1 '^FFMPEG_CONFIGURATION=' "$work/build/ffmpeg/ffbuild/config.mak" | cut -d= -f2-)"
} >"$info"

log "Installed FFmpeg $FFMPEG_VERSION into $prefix"
cat "$info"

# The shared libraries' own dependencies, for the CI log.
log "Shared library dependencies"
case $os in
    macos) for f in "$prefix"/lib/lib*.*.dylib; do [ -L "$f" ] || otool -L "$f"; done ;;
    linux) for f in "$prefix"/lib/lib*.so.*.*.*; do echo "$f"; readelf -d "$f" | grep NEEDED; done ;;
    windows) for f in "$prefix"/bin/*.dll; do echo "$f"; objdump -p "$f" | grep 'DLL Name'; done ;;
esac
