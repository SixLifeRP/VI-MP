// Where the game's picture is inside its window. On Windows it is the whole client area, always. WinMac (the layer
// that runs the game on a Mac) draws a 16:9 picture in the middle and leaves black bars around it when the window has
// another shape. What VI:MP draws, the servers' pages and the mouse go by the picture, as they do on Windows.
// Plain C, for launcher/macos/nui/win/vimp-nui-mac.c too. Tested by picture_test.cpp.
#pragma once
#include <windows.h>

typedef struct VimpPicture {
    int x, y, w, h;  // inside the client area, in its pixels
} VimpPicture;

// The biggest 16:9 rectangle in the middle of w x h, in whole pixels.
static inline VimpPicture vimp_picture_fit(int w, int h) {
    VimpPicture p = {0, 0, w, h};
    if (w <= 0 || h <= 0) return p;
    if ((long long)w * 9 > (long long)h * 16) p.w = (int)((long long)h * 16 / 9);
    else p.h = (int)((long long)w * 9 / 16);
    if (p.w < 1) p.w = 1;
    if (p.h < 1) p.h = 1;
    p.x = (w - p.w) / 2;
    p.y = (h - p.h) / 2;
    return p;
}

// Whether the layer under the game leaves bars. The Mac launcher starts WinMac with WINMAC_MODS_DIR, which the game
// and the programs it starts inherit; WINMAC_METAL_ASPECT_16_9=0 is WinMac's own option to stretch the picture.
static inline int vimp_picture_barred(void) {
    char value[4] = {0};
    if (!GetEnvironmentVariableA("WINMAC_MODS_DIR", NULL, 0)) return 0;
    return !(GetEnvironmentVariableA("WINMAC_METAL_ASPECT_16_9", value, sizeof value) == 1 && value[0] == '0');
}

// The picture in a client area of w x h.
static inline VimpPicture vimp_picture(int w, int h) {
    static int barred = -1;  // the same for the whole session
    VimpPicture whole = {0, 0, w, h};
    if (barred < 0) barred = vimp_picture_barred();
    return barred ? vimp_picture_fit(w, h) : whole;
}
