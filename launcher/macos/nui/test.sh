#!/bin/sh
# Offline checks of a page host that build.sh made. They need the WindowServer and an Apple silicon Mac, not Wine,
# MinGW or the game, and show nothing. tests/host_page.py is the one that shows a page and tries its input.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
    printf 'Usage: %s <output directory of build.sh> [scratch-parent]\n' "$0" >&2
    exit 2
fi
built=$(cd "$1" && pwd)
scratch=${2:-"${TMPDIR:-/tmp}"}
mkdir -p "$scratch"
work=$(mktemp -d "$scratch/vimp-nui-check.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/nui" "$work/probe"
ditto "$built/vimp-nui-host.app" "$work/nui/vimp-nui-host.app"
ditto "$built/Chromium Embedded Framework.framework" "$work/nui/Chromium Embedded Framework.framework"
# The launch configuration test validates the shim path but never starts the Windows executable.
: > "$work/nui/vimp-nui-mac.exe"
xcrun swiftc -O -swift-version 5 "$here/../NUIConfig.swift" "$here/tests/LauncherHostTests.swift" -o "$work/launcher-host-tests"
"$work/launcher-host-tests" "$work"
if ! python3 "$here/tests/host_protocol.py" "$work/nui" "$work/probe"; then
    tail -50 "$work/probe/host.stderr" >&2
    exit 1
fi
