#!/bin/sh
# Download the official CEF SDK for the Mac page host (141 MB), check it and unpack it. Prints its folder.
# The version is the one Windows uses (experiments/nui-cef/cef-pinned.cmake): move both together.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
version="158.0.7+g8900448+chromium-158.0.8127.108"
sha256=45a375d112040bd5b1aa38df1dedb6152b5bc44fd5cf5ee5fca85a3050aa7647
archive="cef_binary_${version}_macosarm64_minimal.tar.bz2"
if [ "$#" -gt 1 ]; then
    printf 'Usage: %s [folder]\n' "$0" >&2
    exit 2
fi
sdk=${1:-"$here/build/cef-sdk"}
if [ "$(cat "$sdk/vimp-cef-version.txt" 2>/dev/null)" != "$version" ]; then
    mkdir -p "$(dirname "$sdk")"
    work=$(mktemp -d "$(dirname "$sdk")/.cef.XXXXXX")
    trap 'rm -rf "$work"' EXIT
    curl -fsSL --retry 3 -o "$work/cef.tar.bz2" "https://cef-builds.spotifycdn.com/$(printf %s "$archive" | sed 's/+/%2B/g')"
    echo "$sha256  $work/cef.tar.bz2" | shasum -a 256 -c - >&2
    mkdir "$work/sdk"
    tar -xjf "$work/cef.tar.bz2" -C "$work/sdk" --strip-components 1
    echo "$version" > "$work/sdk/vimp-cef-version.txt"
    rm -rf "$sdk"
    mv "$work/sdk" "$sdk"
fi
printf '%s\n' "$sdk"
