#!/usr/bin/env bash
# Downloads Microsoft's official ONNX Runtime for this machine's OS and CPU from
# nuget.org, into the folder .cargo/config.toml points ONNXRUNTIME_LIB_DIR at
# (ADR-0035).
#
#   third_party/onnxruntime/fetch.sh [--cuda] [--prefix DIR]
#
# --cuda    also unpack the CUDA provider library (200-290 MB; Linux and Windows)
# --prefix  where to unpack it (default: third_party/onnxruntime/dist)
#
# The version, URLs and SHA-256 pins are in versions.env. A package that doesn't
# match its pin is refused before anything is unpacked. Needs curl, and unzip on
# macOS and Linux. On Windows, run it in Git Bash; it unpacks with the tar.exe
# that Windows 10 and later include. ONNX Runtime comes for macOS on Apple
# silicon, Linux x64 and Windows x64, the platforms ADR-0035 supports.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
prefix=$here/dist
cuda=

while [ $# -gt 0 ]; do
    case $1 in
        --cuda) cuda=1; shift ;;
        --prefix) prefix=$2; shift 2 ;;
        -h | --help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
    esac
done

# shellcheck source=versions.env
. "$here/versions.env"

case $(uname -s)-$(uname -m) in
    Darwin-arm64)
        url=$ONNXRUNTIME_MACOS_URL sha256=$ONNXRUNTIME_MACOS_SHA256
        from=runtimes/osx-arm64/native
        libraries=(libonnxruntime.dylib)
        cuda_library= ;;
    Linux-x86_64)
        url=$ONNXRUNTIME_LINUX_URL sha256=$ONNXRUNTIME_LINUX_SHA256
        from=runtimes/linux-x64/native
        libraries=(libonnxruntime.so libonnxruntime_providers_shared.so)
        cuda_library=libonnxruntime_providers_cuda.so ;;
    MINGW*-x86_64 | MSYS*-x86_64 | CYGWIN*-x86_64)
        url=$ONNXRUNTIME_WINDOWS_URL sha256=$ONNXRUNTIME_WINDOWS_SHA256
        from=runtimes/win-x64/native
        libraries=(onnxruntime.dll onnxruntime_providers_shared.dll)
        cuda_library=onnxruntime_providers_cuda.dll ;;
    *) echo "fetch.sh: no ONNX Runtime package for $(uname -s) on $(uname -m)" >&2; exit 1 ;;
esac
if [ -n "$cuda" ]; then
    if [ -z "$cuda_library" ]; then
        echo "fetch.sh: there is no CUDA on $(uname -s)" >&2
        exit 1
    fi
    libraries+=("$cuda_library")
fi

sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

# unpack DIR FOLDER FILE...: unpack only these files of the package's FOLDER
# (. is its top) straight into DIR.
unpack() {
    local dir=$1 folder=$2
    shift 2
    local files=("$@") depth=0
    if [ "$folder" != . ]; then
        files=("${files[@]/#/$folder/}")
        depth=$(awk -F/ '{ print NF }' <<<"$folder")
    fi
    case $(uname -s) in
        # Git Bash has no unzip, and its own tar can't read a zip. Windows'
        # tar.exe is bsdtar, which can.
        MINGW* | MSYS* | CYGWIN*)
            "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf "$(cygpath -w "$tmp/package.zip")" \
                -C "$(cygpath -w "$dir")" --strip-components "$depth" "${files[@]}" ;;
        *) unzip -qj "$tmp/package.zip" "${files[@]}" -d "$dir" ;;
    esac
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $url"
curl -fsSL --retry 3 -o "$tmp/package.zip" "$url"
got=$(sha256 "$tmp/package.zip")
if [ "$got" != "$sha256" ]; then
    echo "fetch.sh: checksum mismatch for $url: expected $sha256, got $got" >&2
    exit 1
fi

rm -rf "$prefix"
mkdir -p "$prefix/lib" "$prefix/share/licenses/onnxruntime"
unpack "$prefix/lib" "$from" "${libraries[@]}"
unpack "$prefix/share/licenses/onnxruntime" . LICENSE ThirdPartyNotices.txt
{
    echo "ONNX Runtime $ONNXRUNTIME_VERSION"
    echo "package: $url"
    echo "sha256: $sha256"
    echo "libraries: ${libraries[*]}"
} > "$prefix/share/onnxruntime-package.txt"
echo "Unpacked into $prefix"
cat "$prefix/share/onnxruntime-package.txt"
