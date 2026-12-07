#!/usr/bin/env bash
# Downloads the FFmpeg that CI built for this machine's OS and CPU, into the
# folder .cargo/config.toml points FFMPEG_DIR at (ADR-0013).
#
#   third_party/ffmpeg/fetch.sh [--branch BRANCH | --run RUN_ID] [--prefix DIR]
#
# --branch  take the build from the newest successful CI run on BRANCH (default: main)
# --run     take the build from this CI run instead
# --prefix  where to unpack it (default: third_party/ffmpeg/dist)
#
# Needs the GitHub CLI (gh), signed in. On Windows, run it in Git Bash. CI
# builds for macOS on Apple silicon, Linux x64 and Windows x64; anywhere else,
# run build.sh instead. The build matches the pins on that branch, so if you
# changed versions.env, configure.flags, build.sh or patches/, run build.sh.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
prefix=$here/dist
branch=main
run=

while [ $# -gt 0 ]; do
    case $1 in
        --branch) branch=$2; shift 2 ;;
        --run) run=$2; shift 2 ;;
        --prefix) prefix=$2; shift 2 ;;
        -h | --help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
done

# The names GitHub gives runner.os and runner.arch, which name the artifact.
case $(uname -s) in
    Darwin) os=macOS ;;
    Linux) os=Linux ;;
    MINGW* | MSYS* | CYGWIN*) os=Windows ;;
    *) echo "fetch.sh: no CI build for $(uname -s); run build.sh" >&2; exit 1 ;;
esac
case $(uname -m) in
    arm64 | aarch64) arch=ARM64 ;;
    x86_64 | amd64) arch=X64 ;;
    *) echo "fetch.sh: no CI build for $(uname -m); run build.sh" >&2; exit 1 ;;
esac
name=ffmpeg-$os-$arch

repo=$(cd "$here" && gh repo view --json nameWithOwner -q .nameWithOwner)
if [ -z "$run" ]; then
    run=$(gh run list --repo "$repo" --workflow ci.yml --branch "$branch" --status success \
        --limit 1 --json databaseId -q '.[0].databaseId')
    if [ -z "$run" ]; then
        echo "fetch.sh: no successful CI run on $branch; run build.sh" >&2
        exit 1
    fi
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $name from CI run $run of $repo"
if ! gh run download "$run" --repo "$repo" --name "$name" --dir "$tmp"; then
    echo "fetch.sh: CI run $run has no $name artifact (artifacts expire after 90 days); run build.sh" >&2
    exit 1
fi

rm -rf "$prefix"
mkdir -p "$prefix"
tar -xzf "$tmp/$name.tar.gz" -C "$prefix"
echo "Unpacked into $prefix"
cat "$prefix/share/ffmpeg-build.txt"
