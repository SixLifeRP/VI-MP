#!/bin/sh
# Build the page host with Chromium (CEF) instead of WebKit, as a bundle of its own. An experiment: the app does not
# use it. Needs the official CEF SDK already unpacked (cef-pinned.sh names it); this script downloads nothing.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
if [ "$#" -ne 2 ]; then
    printf 'Usage: %s <unpacked CEF SDK> <output directory>\n' "$0" >&2
    exit 2
fi
sdk=$(cd "$1" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
work="$out/obj"
app="$out/vimp-nui-host.app"
framework="Chromium Embedded Framework.framework"
name=vimp-nui-host
target=arm64-apple-macos13.0
[ -d "$sdk/Release/$framework" ] || { echo "No $framework in $sdk/Release." >&2; exit 1; }
mkdir -p "$work"
rm -rf "$app"

cmake -S "$sdk" -B "$work/wrapper" -G Ninja -DCMAKE_BUILD_TYPE=Release -DPROJECT_ARCH=arm64 >/dev/null
cmake --build "$work/wrapper" --target libcef_dll_wrapper
wrapper=$(find "$work/wrapper" -name libcef_dll_wrapper.a | head -n 1)

cxx() {
    xcrun clang++ -target "$target" -std=c++20 -fobjc-arc -fno-exceptions -fno-rtti -fvisibility=hidden -O2 -Wall -Wextra \
        -Wno-unused-parameter -Wno-missing-field-initializers -DNDEBUG -isystem "$sdk" -I "$here" "$@"
}
cxx -c "$here/VimpCef.mm" -o "$work/VimpCef.o"
cxx "$here/helper.mm" "$wrapper" -framework AppKit -o "$work/helper"
cp "$here/../host/Host.swift" "$work/main.swift"  # swiftc wants this name for the file that has the program's own code
xcrun swiftc -target "$target" -O -swift-version 5 -DVIMP_NUI_CEF -import-objc-header "$here/VimpCef.h" \
    "$work/main.swift" "$here/Page.swift" "$work/VimpCef.o" "$wrapper" -lc++ \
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
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$work/$name" "$app/Contents/MacOS/$name"
cp "$here/../host/page.js" "$app/Contents/Resources/page.js"
cp "$sdk/LICENSE.txt" "$app/Contents/Resources/CEF-LICENSE.txt"
cp "$sdk/CREDITS.html" "$app/Contents/Resources/Chromium-CREDITS.html"
plist "$app/Contents/Info.plist" "$name" app.vimp.nui-host

# A versioned framework, as CEF's own CMake macro makes it: codesign refuses the flat one.
to="$app/Contents/Frameworks/$framework"
mkdir -p "$to/Versions"
ditto "$sdk/Release/$framework" "$to/Versions/A"
ln -s A "$to/Versions/Current"
for item in "Chromium Embedded Framework" Libraries Resources; do ln -s "Versions/Current/$item" "$to/$item"; done

sign() { codesign --force --timestamp=none --sign - "$@"; }
find "$to/Versions/A/Libraries" -type f -name '*.dylib' | while IFS= read -r library; do sign "$library"; done
sign "$to"
for role in "" " (Alerts)" " (GPU)" " (Plugin)" " (Renderer)"; do
    helper="$app/Contents/Frameworks/$name Helper$role.app"
    mkdir -p "$helper/Contents/MacOS"
    cp "$work/helper" "$helper/Contents/MacOS/$name Helper$role"
    suffix=$(printf %s "$role" | tr -d ' ()' | tr '[:upper:]' '[:lower:]')
    plist "$helper/Contents/Info.plist" "$name Helper$role" "app.vimp.nui-host.helper${suffix:+.$suffix}"
    sign "$helper"
done
sign "$app"
codesign --verify --deep --strict "$app"
printf 'Built %s\n' "$app"
