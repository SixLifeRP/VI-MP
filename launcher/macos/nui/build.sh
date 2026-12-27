#!/bin/sh
# Build the native page host, its Chromium framework and the Wine helper. Uses installed tools and the CEF SDK that
# fetch-cef.sh has downloaded; downloads nothing itself.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$#" -gt 1 ]; then
    printf 'Usage: %s [output-directory]\n' "$0" >&2
    exit 2
fi
out=${1:-"$here/build"}
sdk=${VIMP_MACOS_CEF_SDK:-"$here/build/cef-sdk"}
if [ ! -s "$sdk/vimp-cef-version.txt" ]; then
    echo "The CEF SDK is missing. Run launcher/macos/nui/fetch-cef.sh first (it downloads 141 MB)." >&2
    exit 1
fi
PATH="/opt/homebrew/bin:$PATH"
mkdir -p "$out"
x86_64-w64-mingw32-gcc -municode -O2 -Wall -Wextra -Werror -Wl,--no-insert-timestamp "$here/win/vimp-nui-mac.c" -lws2_32 \
    -o "$out/vimp-nui-mac.exe"
sh "$here/build-host.sh" "$sdk" "$out"
