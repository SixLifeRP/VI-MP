// The faces the host's overlay writes with: Segoe UI, and Consolas for the console. The overlay (host/overlay.cpp) draws
// them and the interface (ui_kit.h) measures them, so both ask here. Windows always has the two; Wine on a Mac or on
// Linux has neither, and whatever it put in their place was not the face that was measured: texts ran out of their plates.
#pragma once
#include <windows.h>

namespace plainface {

inline bool installed(const wchar_t* family) {
    LOGFONTW want{};
    want.lfCharSet = DEFAULT_CHARSET;
    lstrcpynW(want.lfFaceName, family, LF_FACESIZE);
    bool found = false;
    HDC dc = GetDC(nullptr);
    EnumFontFamiliesExW(dc, &want, [](const LOGFONTW*, const TEXTMETRICW*, DWORD, LPARAM f) {
        *reinterpret_cast<bool*>(f) = true;
        return 0;
    }, reinterpret_cast<LPARAM>(&found), 0);
    ReleaseDC(nullptr, dc);
    return found;
}

template <size_t N>
const wchar_t* first(const wchar_t* const (&families)[N]) {
    for (const wchar_t* f : families)
        if (installed(f)) return f;
    return families[0];
}

inline const wchar_t* text() {
    static const wchar_t* const face = first({L"Segoe UI", L"Arial", L"Helvetica", L"Liberation Sans", L"DejaVu Sans", L"Tahoma"});
    return face;
}
inline const wchar_t* mono() {
    static const wchar_t* const face = first({L"Consolas", L"Menlo", L"Courier New", L"Liberation Mono", L"DejaVu Sans Mono", L"Courier"});
    return face;
}

}  // namespace plainface
