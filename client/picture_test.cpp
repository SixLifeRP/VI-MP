// picture.h: where the game's picture is inside its window.
#include "picture.h"

#include <cstdio>

static int g_bad = 0;

static void same(const char* what, VimpPicture p, int x, int y, int w, int h) {
    if (p.x == x && p.y == y && p.w == w && p.h == h) return;
    printf("FAIL %s: %d,%d %dx%d, expected %d,%d %dx%d\n", what, p.x, p.y, p.w, p.h, x, y, w, h);
    ++g_bad;
}

static void yes(const char* what, bool ok) {
    if (ok) return;
    printf("FAIL %s\n", what);
    ++g_bad;
}

int main() {
    same("16:9", vimp_picture_fit(1920, 1080), 0, 0, 1920, 1080);
    same("a MacBook's window", vimp_picture_fit(3440, 1876), 52, 0, 3335, 1876);
    same("a taller window", vimp_picture_fit(1728, 1080), 0, 54, 1728, 972);
    same("no size yet", vimp_picture_fit(0, 0), 0, 0, 0, 0);
    same("a thin window", vimp_picture_fit(1, 900), 0, 449, 1, 1);

    SetEnvironmentVariableA("WINMAC_MODS_DIR", nullptr);
    SetEnvironmentVariableA("WINMAC_METAL_ASPECT_16_9", nullptr);
    yes("no bars anywhere but in WinMac", !vimp_picture_barred());
    SetEnvironmentVariableA("WINMAC_MODS_DIR", "Z:\\session\\mods");
    yes("WinMac leaves bars", vimp_picture_barred());
    SetEnvironmentVariableA("WINMAC_METAL_ASPECT_16_9", "0");
    yes("unless it stretches the picture", !vimp_picture_barred());
    SetEnvironmentVariableA("WINMAC_MODS_DIR", nullptr);
    same("Windows: the whole client area", vimp_picture(3440, 1440), 0, 0, 3440, 1440);

    if (!g_bad) printf("picture: ok\n");
    return g_bad ? 1 : 0;
}
