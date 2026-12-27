# The official macOS arm64 build of the Chromium that VI:MP uses on Windows (experiments/nui-cef/cef-pinned.cmake).
cef_archive="cef_binary_158.0.7+g8900448+chromium-158.0.8127.108_macosarm64_minimal.tar.bz2"
cef_url="https://cef-builds.spotifycdn.com/$(printf %s "$cef_archive" | sed 's/+/%2B/g')"
cef_sha256=""
