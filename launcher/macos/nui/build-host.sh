#!/bin/sh
# Build the native page host, vimp-nui-host.app, whole: with Chromium's framework inside, which its sandbox requires,
# and signed with it. VI-MP.app carries it without the framework; that goes in a zip of its own, and the launcher puts
# the two together again (tools/package-macos-launcher.sh, ../Chromium.swift).
# Needs Apple's command line tools and the CEF SDK (fetch-cef.sh). Downloads nothing.
# VIMP_MACOS_SIGN_IDENTITY: a Developer ID to sign with; ad hoc without it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$#" -ne 2 ] || [ ! -s "$1/vimp-cef-version.txt" ]; then
    printf 'Usage: %s <CEF SDK of fetch-cef.sh> <output directory>\n' "$0" >&2
    exit 2
fi
sdk=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
framework="Chromium Embedded Framework.framework"
name=vimp-nui-host
target=arm64-apple-macos13.0
identity=${VIMP_MACOS_SIGN_IDENTITY:--}
work=$(mktemp -d "$out/.build.XXXXXX")
trap 'rm -rf "$work"' EXIT

cxx() {
    xcrun clang++ -target "$target" -std=c++20 -fno-exceptions -fno-rtti -fvisibility=hidden -fvisibility-inlines-hidden \
        -O2 -DNDEBUG "$@"
}
# CEF's C++ half, kept in the SDK's folder: it only changes with the SDK.
wrapper="$sdk/libcef_dll_wrapper.a"
if [ ! -s "$wrapper" ]; then
    mkdir "$work/wrapper"
    (cd "$sdk" && find libcef_dll \( -name '*.cc' -o -name '*.mm' \) ! -name '*_win.cc' ! -name '*_linux.cc') > "$work/sources"
    export sdk work target
    # One compiler per processor; the object's name is the source's path.
    # shellcheck disable=SC2016
    xargs -n 1 -P "$(sysctl -n hw.ncpu)" sh -c 'xcrun clang++ -target "$target" -std=c++20 -fno-exceptions -fno-rtti \
        -fvisibility=hidden -fvisibility-inlines-hidden -O2 -DNDEBUG -DWRAPPING_CEF_SHARED -w -I "$sdk" -c "$sdk/$1" \
        -o "$work/wrapper/$(printf %s "$1" | tr / _).o"' sh < "$work/sources"
    xcrun libtool -static -o "$work/wrapper.a" "$work"/wrapper/*.o
    mv "$work/wrapper.a" "$wrapper"
fi

own() { cxx -fobjc-arc -Wall -Wextra -Werror -Wno-unused-parameter -isystem "$sdk" -I "$here/host" "$@"; }
own -c "$here/host/VimpCef.mm" -o "$work/VimpCef.o"
own "$here/host/helper.mm" "$wrapper" -framework AppKit -o "$work/helper"
cp "$here/host/Host.swift" "$work/main.swift"  # swiftc wants this name for the file with the program's own code
xcrun swiftc -target "$target" -O -swift-version 5 -import-objc-header "$here/host/VimpCef.h" \
    "$work/main.swift" "$here/host/Page.swift" "$work/VimpCef.o" "$wrapper" -lc++ \
    -framework AppKit -framework CoreVideo -framework IOSurface -framework Metal -framework QuartzCore -o "$work/$name"

plist() { # file, executable, identifier
    cat > "$1" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$2</string>
<key>CFBundleIdentifier</key><string>$3</string>
<key>CFBundleName</key><string>$2</string>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSEnvironment</key><dict><key>MallocNanoZone</key><string>0</string></dict>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict></plist>
PLIST
}
# Chromium's own scripts are compiled while they run, which the hardened runtime of a Developer ID build forbids
# without this.
cat > "$work/jit.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.cs.allow-jit</key><true/></dict></plist>
PLIST
sign() {
    if [ "$identity" = - ]; then
        codesign --force --timestamp=none --sign - "$@"
    else
        codesign --force --options runtime --timestamp --sign "$identity" "$@"
    fi
}

app="$work/$name.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$work/$name" "$app/Contents/MacOS/$name"
cp "$here/host/page.js" "$app/Contents/Resources/page.js"
plist "$app/Contents/Info.plist" "$name" app.vimp.nui-host
for role in "" " (Alerts)" " (GPU)" " (Plugin)" " (Renderer)"; do
    helper="$app/Contents/Frameworks/$name Helper$role.app"
    mkdir -p "$helper/Contents/MacOS"
    cp "$work/helper" "$helper/Contents/MacOS/$name Helper$role"
    suffix=$(printf %s "$role" | tr -d ' ()' | tr '[:upper:]' '[:lower:]')
    plist "$helper/Contents/Info.plist" "$name Helper$role" "app.vimp.nui-host.helper${suffix:+.$suffix}"
    case "$role" in
        " (GPU)" | " (Renderer)") sign --entitlements "$work/jit.plist" "$helper" ;;
        *) sign "$helper" ;;
    esac
done
# A versioned framework, as CEF's own CMake macro makes it: codesign refuses the flat one of the SDK.
to="$app/Contents/Frameworks/$framework"
mkdir -p "$to/Versions"
ditto "$sdk/Release/$framework" "$to/Versions/A"
cp "$sdk/LICENSE.txt" "$to/Versions/A/Resources/CEF-LICENSE.txt"
cp "$sdk/CREDITS.html" "$to/Versions/A/Resources/Chromium-CREDITS.html"
ln -s A "$to/Versions/Current"
for item in "Chromium Embedded Framework" Libraries Resources; do ln -s "Versions/Current/$item" "$to/$item"; done
find "$to/Versions/A/Libraries" -type f -name '*.dylib' | while IFS= read -r library; do sign "$library"; done
sign "$to"
sign "$app"
codesign --verify --deep --strict "$app"

rm -rf "${out:?}/$name.app"
mv "$app" "$out/$name.app"
# The version the launcher knows it by: CEF's own three numbers, as on Windows.
sed 's/+.*//' "$sdk/vimp-cef-version.txt" > "$out/cef-version.txt"
printf 'Built %s\n' "$out"
