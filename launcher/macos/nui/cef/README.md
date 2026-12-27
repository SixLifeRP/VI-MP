# The Mac page host with Chromium (experiment)

The same `vimp-nui-host` as `../host`, with the pages drawn by Chromium (CEF) instead of WebKit. **The app does not use
it.** It exists to decide whether the Mac should have the engine that Windows is moving to (`docs/NUI-CEF.md`), and pins
the same CEF version.

```sh
sh launcher/macos/nui/cef/build.sh <unpacked CEF SDK> <output folder>   # cef-pinned.sh names the SDK; downloads nothing
python3 launcher/macos/nui/tests/host_protocol.py <output folder>/vimp-nui-host.app/Contents/MacOS <folder for logs>
python3 launcher/macos/nui/cef/compare/compare.py <folder> webkit=<vimp-nui-host> chromium=<vimp-nui-host>
```

It needs macOS 13 on Apple silicon, CMake and Ninja. The result is signed ad hoc.

## How it works

- Chromium cannot make a window of its own see-through, so each page is drawn off-screen. Its picture arrives as an
  IOSurface, is copied on the GPU into one of ours, and a layer shows it.
- The screen's refresh asks for every picture. Chromium's own timer gave 27 to 43 a second when asked for 60.
- Mouse and wheel are CEF's events. Keys go through the DevTools protocol, which also carries the editing command
  (move by word, copy, paste) that AppKit would give Chromium on a Mac.
- A dropdown list is drawn over the page by the host, so it never opens a menu of the system.

## Measured, 27 December 2026

GitHub's `macos-26` runner (virtual M1, 60 Hz, 1200x675 at 1x), without Wine and without the game. Both hosts pass
`host_protocol.py`. Processor and memory add up every process of the engine.

| | WebKit | Chromium |
|---|---|---|
| Frames a second, HUD / heavy canvas | 60 / 59-60 | 59-60 / 59-60 |
| Processor, HUD / heavy canvas | 5-9 % / 31-49 % | 21-31 % / 38-52 % |
| Memory, one page | 62-98 MB | 265-304 MB |
| Memory, three pages | 107-149 MB | 379-410 MB |
| Host on disk / zipped | 0.35 MB / 0.13 MB | 359 MB / 155 MB |
| Copy and paste, choosing in a `<select>` | no | yes |
| Page events are trusted (`isTrusted`) | mouse only, in part | yes |
| H.264, HEVC, AAC | yes | no (official CEF build) |

The first Chromium page after a cold start had one stall of 0.7 seconds.

## Not done

- Not tried in the game, under Wine, on a Retina screen or on a real Mac.
- No input method (IME), no HTML drag and drop, and no keyboard for a page that owns its window (the mode without the
  in-game sections).
- H.264 and AAC need a CEF build with proprietary codecs.
- Not notarized: a release would need every helper signed, with the hardened runtime and `allow-jit` for two of them.
