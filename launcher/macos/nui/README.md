# VI:MP resource pages (NUI) on a Mac

VI:MP shows a server's pages (HUDs, menus: FiveM's NUI) through a helper program, `vimp.exe nui`, which
draws them with WebView2. WebView2 does not run under Wine: the helper connects to the game and ends at
once, so on a Mac no page was ever drawn.

This folder contains the native page helper used by VI:MP.app on Apple Silicon. It speaks the existing
VI:MP page protocol; the stock Windows helper, client plug-in and game binary do not change.

```
game (Wine) ── starts ──▶ vimp-nui-mac.exe (Wine) ── local socket ──▶ vimp-nui-host (native)
game (Wine) ◀──────────── page protocol, local socket ────────────────────┘
```

| File | What it is |
| --- | --- |
| `win/vimp-nui-mac.c` | The half inside Wine, started by the game in place of `vimp.exe nui`. It tells the native half the game's port, where the game's client area is, whether the game is in front, and passes on the keys and the mouse the game hands to pages. Other jobs (`servers`, `play`, `stream-fetch`) go to the real `vimp.exe`. |
| `host/Host.swift` | The native half: a see-through window over the game that lets the mouse through, with one page per resource. Speaks VI:MP's page protocol with the game. |
| `host/Page.swift`, `host/VimpCef.mm` | A page in Chromium (CEF), and what the game's keys and mouse do in it. |
| `host/helper.mm` | Chromium's other processes (renderer, GPU, network). |
| `host/page.js` | Put into every page: `GetParentResourceName`, callbacks through `fetch`/`XMLHttpRequest`, errors to the client log. |
| `fetch-cef.sh` | Downloads the official CEF build, pinned by version and SHA-256 (141 MB). The version is the one of Windows (`experiments/nui-cef/cef-pinned.cmake`): move both together. |
| `build.sh`, `build-host.sh` | Build both halves into `build/`. They download nothing. |

Chromium is the only engine: there is no WebKit to fall back to.

## Build and package

```sh
sh launcher/macos/nui/fetch-cef.sh            # once
sh launcher/macos/nui/build.sh /path/to/staging/nui
```

Needs Apple's command line tools and an already installed `x86_64-w64-mingw32-gcc`. The host is for Apple silicon and
macOS 13. What comes out:

| Output | Where it goes |
| --- | --- |
| `vimp-nui-host.app` | The host, whole, with Chromium's framework (350 MB) inside. `tools/package-macos-launcher.sh` takes the framework out: the rest goes inside VI:MP.app, in `Contents/Resources/nui/`, and the framework into `VI-MP-chromium-<version>-macos-arm64.zip`. It writes the zip's name, size and SHA-256 into `nui/chromium.txt`. |
| `vimp-nui-mac.exe` | `Contents/Resources/nui/`. |
| `cef-version.txt` | For the packager. |

The launcher downloads that zip from its own version's release the first time it opens (`../Chromium.swift`) and keeps
it in `~/Library/Application Support/VI-MP/Chromium/<version>/`. Another VI:MP with the same Chromium downloads nothing.
**A build whose version has no release with that zip cannot download it**: unpack the zip into that folder by hand.

At Play the launcher puts a copy of the host and the framework together in that folder, once for each host. Chromium's
sandbox only lets its processes read inside the program they belong to, so the framework cannot stay outside. The host
is signed with the framework in it: put together, its signature is whole; alone in VI:MP.app it is not, and Apple's
notary service has not been asked what it thinks of that.

VI:MP.app starts the packaged host itself, verifies the loopback readiness line and keeps its standard
input open until the game exits. It launches the Wine game with the matching session token and helper.
For compatible VODKA runners, `VIMP_NUI_MAC=0` disables the runner's optional second page host, not the
host already started by VI:MP.app. The app never edits VODKA's scripts, binaries, or original mods.
The launcher writes a small marker in the disposable session mods directory so the client uses the
native overlay rather than trying to hook the game's Present path. If the helper cannot start, check
the session's page-host log. A readiness line means the helper is listening; it does not prove a game
window or resource page is visible.

These variables exist for development of the helper itself. The packaged launcher does not inherit them
from the shell:

| Variable | Effect |
| --- | --- |
| `VIMP_NUI_MAC_INGAME=0` | Wine shim: don't create in-game input sections. A page that asks for the keyboard then takes the front itself. |
| `VIMP_NUI_MAC_UNDER_ARROW=1` | Native host, experimental and off by default: try to order the pages under VI:MP's drawn arrow in fullscreen. |
| `VIMP_NUI_MAC_DEBUG_DIR=<folder>` | Native host: write `status.json`; sending SIGUSR1 snapshots the resource pages, not the desktop. |
| `VIMP_NUI_MAC_TEST=1` | Native host, synthetic local tests only: don't require Wine to be the app in front. |

## How it works

- **Where.** The Wine half reports the game's client area in Wine's screen coordinates (top left of the
  main screen, in Wine's pixels) and Wine's screen size. The host scales by `Mac screen width / Wine
  screen width`, so Wine's "Retina mode" needs no setting. The window is one level above the game's.
- **When.** Pages are shown while a page is open, the game's window is visible, and the game is the
  program in front (Wine says so, and macOS agrees). Switch to another program and they hide.
- **Input.** VI:MP's own "in-game mode": the Wine half makes the named sections `vimp.asi` asks for, the
  game keeps the keyboard and puts the keys and mouse a page should get into a ring, and the host gives
  them to the page. The host's window never becomes the active one, so the game never loses the focus.
  The picture section of that mode stays empty: the pages are in the host's window, not in the game's
  frame. Recording only the game framebuffer omits these pages. The per-session marker keeps
  `vimp.asi` from trying the `Present` hook for them.
- **The picture.** Chromium cannot make a window of its own see-through, so each page is drawn off-screen. Its picture
  arrives as an IOSurface, is copied on the GPU into one of ours, and a layer shows it. The screen's refresh asks for
  every picture: Chromium's own timer gave 27 to 43 a second when asked for 60. A dropdown list is drawn over the page
  by the host.
- **Keys and mouse.** Mouse and wheel are CEF's events. Keys go through the DevTools protocol, which also carries the
  editing command (move by word, copy, paste) that AppKit would give Chromium on a Mac. When the game gives the in-game
  mode up, the window takes the keyboard and the mouse itself and passes them on the same way.
- **WinMac's mouse.** After a click in the game WinMac hides and pins the Mac's cursor for the camera, until the game's
  window loses the keyboard. So under WinMac a page with the cursor (without `SetNuiFocusKeepInput`) takes the front, with
  the keyboard and the mouse, and gives it back when it closes; the next click in the game steers the camera again. The
  game's own keys do not arrive meanwhile. A page that keeps the game's input has no visible cursor there: F6 is WinMac's
  key to let go of the mouse.
- **WinMac's black bars.** The window covers the game's whole client area, the pages only its 16:9 picture
  (`client/picture.h`), as on Windows. A click on a bar stays with the page that has the mouse.
- **Addresses.** A page is `nui://<resource>/<file>`, served from what the game sent.
  `https://cfx-nui-<resource>/…` is turned into that. `https://<resource>/<name>` is a callback.

## Upstream helper observations (2026-12-19)

Windowed and borderless: both pages of a local test server drawn over the game and lined up with its
client area, real keyboard and mouse reaching a page (click, hover, lower and upper case, Shift
characters, Backspace, Escape, function keys, wheel). The window's level follows the game's: 0 in a
window (pages on 1), 27 when it fills the screen (pages on 28).

Those upstream runs do not validate this packaged launch path. Not checked: with the game filling the screen, whether VI:MP's own arrow cursor stays visible over an
opaque part of a page (see `VIMP_NUI_MAC_UNDER_ARROW`); more than one monitor; `VIMP_NUI_MAC_INGAME=0`;
sound and video in a page.

## Measured, 27 December 2026

GitHub's `macos-26` runner (virtual M1, 60 Hz, 1200x675 at 1x), without Wine and without the game, against the WebKit
host that this one replaced. Processor and memory add up every process of the engine.

| | WebKit | Chromium |
|---|---|---|
| Frames a second, HUD / heavy canvas | 60 / 59-60 | 59-60 / 59-60 |
| Processor, HUD / heavy canvas | 5-9 % / 31-49 % | 21-31 % / 38-52 % |
| Memory, one page | 62-98 MB | 265-304 MB |
| Memory, three pages | 107-149 MB | 379-410 MB |
| Copy and paste, choosing in a `<select>` | no | yes |
| Page events are trusted (`isTrusted`) | mouse only, in part | yes |
| H.264, HEVC, AAC | yes | no (official CEF build) |

The first page after a cold start had one stall of 0.7 seconds.

## Limits

- Not tried in the game, under Wine, on a Retina screen or on a real Mac yet.
- Page storage (`localStorage`) lasts for one session.
- No input method (IME) and no HTML drag and drop.
- No H.264, HEVC or AAC: they need a CEF build with proprietary codecs. WebM, Opus, Ogg and MP3 play.
- VI:MP's own interface (chat, player list, name tags) is not part of this: it is drawn by
  `vimp.dll` with Direct2D, which is a separate problem under Wine.

## Test without the game

```sh
sh launcher/macos/nui/test.sh <output of build.sh>
python3 launcher/macos/nui/tests/host_page.py <folder for results> <output of build.sh>
```

The first uses the actual native host and two resource pages, hidden. It needs a macOS WindowServer, Python 3 and Swift,
but not Wine, MinGW, a game, or screen-capture permission. The WAV test decodes a fixture without playing audio.

The second shows a page for about two minutes and tries its input, in both modes, and what it costs. It moves the real
mouse, so it needs the Accessibility permission and a Mac nobody is using.

`host/Host.swift` can be driven by a script that plays the game and the Wine half: it prints `PORT <n>`,
takes `H <token> <game port> <hwnd> <pid> <surface>` on that port, and then lines `G` (place), `S`
(sections) and `I` (input). `VIMP_NUI_MAC_TEST=1` skips the check that Wine is the program in front.
