// Said the same way in the browser process (VimpCef.mm) and in the renderer (helper.mm).
#pragma once
#include "include/cef_app.h"
#include "include/cef_scheme.h"

constexpr char kTold[] = "vimp.told";      // page.js to the host: one string, JSON
constexpr char kScript[] = "script";       // extra_info: page.js with the resource's name in it

inline void VimpCefSchemes(CefRawPtr<CefSchemeRegistrar> registrar) {
    // As WebKit treats a custom scheme with a handler: an origin per resource, a secure context, fetch and CORS.
    for (const char* name : {"nui", "nuip"})
        registrar->AddCustomScheme(name, CEF_SCHEME_OPTION_STANDARD | CEF_SCHEME_OPTION_SECURE |
                                             CEF_SCHEME_OPTION_CORS_ENABLED | CEF_SCHEME_OPTION_FETCH_ENABLED);
}
