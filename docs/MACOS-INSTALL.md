# Play VI:MP on a Mac

How to get the VI:MP app for macOS, ready made or built by you, and join a server with it. It is experimental: expect
rough edges. For what is inside the app and how it starts the game, see [MACOS-LAUNCHER.md](MACOS-LAUNCHER.md).

- [What you need](#what-you-need)
- [1. Make the game run on its own](#1-make-the-game-run-on-its-own)
- [2. Get the app](#2-get-the-app): [download it](#option-a-download-it) or [build it](#option-b-build-it-yourself)
- [3. Join a server](#3-join-a-server)
- [Update](#update)
- [If something fails](#if-something-fails)
- [Remove it](#remove-it)

## What you need

| | |
|---|---|
| Mac | Apple silicon (M1 or newer). On an Intel Mac the app only shows the server list |
| macOS | 15 or newer, which WinMac asks for. The VI:MP app itself opens on 13 |
| Game layer | [WinMac](https://github.com/sahib453/WinMac), the program that runs the game on a Mac |
| Game | Your own copy of GTA VI 1.0.2.1. Neither VI:MP nor WinMac includes it, and we cannot help you get it |
| Only to build the app | Apple's Command Line Tools and [Homebrew](https://brew.sh). Not the full Xcode |

VI:MP also knows VODKA for macOS, but only versions that have a `macos/run.sh` file. The ones its project offered on
2026-12-27 no longer have it, so the app does not accept them. Use WinMac.

## 1. Make the game run on its own

1. Download the `WinMac-v...-macOS-arm64.zip` file from
   [WinMac's releases](https://github.com/sahib453/WinMac/releases/latest) and extract the whole folder into Downloads
   or your home folder, where VI:MP looks for it.
2. Open `WinMac.app` and follow its Setup page. It asks for Apple's Game Porting Toolkit, which you download from Apple
   with a free account, and for the folder of your game.
3. Press Play in WinMac and wait until the game is up. The first start prepares the shaders and takes several minutes.
4. Close the game.

VI:MP was tried in the game with WinMac 0.1.18. Do not go on until this works: VI:MP starts the game through WinMac, so what fails here fails there too.

## 2. Get the app

Both options give the same app. Downloading is quicker. Building needs no trust in our file, and macOS does not block an
app made on the same Mac.

### Option A: download it

1. Open [Releases](https://github.com/VI-MP/VI-MP/releases) and download
   `VI-MP-Launcher-v<version>-macos-universal-preview.zip` from the newest version that has it. Take one **newer than
   0.4.0-beta.3**: up to that one, the app installs client 0.3.9, which stays on the loading screen with WinMac. If there
   is none yet, build it (option B).
2. Optional: check the file. In Terminal, run the line below and compare the result with "SHA-256 of the Mac app" at the
   end of that release's notes.

   ```sh
   shasum -a 256 ~/Downloads/VI-MP-Launcher-*.zip
   ```

3. Extract the zip and move `VI-MP.app` to Applications.
4. Open it. macOS blocks it the first time, because Apple has not notarized it. Close the warning, go to **System
   Settings > Privacy & Security**, scroll down to Security, press **Open Anyway** and confirm. If macOS says the app
   contains malware, stop and tell us.

### Option B: build it yourself

Use the Terminal app on the Mac itself, not a remote (SSH) session: the build tests a hidden window.

1. Install Apple's Command Line Tools. If it says they are already installed, go on.

   ```sh
   xcode-select --install
   ```

2. Install [Homebrew](https://brew.sh) with the command on its page, if you do not have it. Then install the compiler for
   the small Windows helper that draws the servers' menus:

   ```sh
   export PATH="/opt/homebrew/bin:$PATH"
   brew install mingw-w64
   ```

3. Download the source. The branch matters: the Mac app is worked on in `develop`.

   ```sh
   cd ~
   git clone --depth 1 --branch develop https://github.com/VI-MP/VI-MP.git
   cd VI-MP
   ```

4. Build it. This compiles the app, runs its tests, signs it for this Mac and packs it. It takes a few minutes and
   downloads nothing.

   ```sh
   export PATH="/opt/homebrew/bin:$PATH"
   rm -rf dist
   VIMP_MACOS_WITH_NUI=1 bash tools/package-macos-launcher.sh dist
   ```

   `VIMP_MACOS_WITH_NUI=1` makes the build stop if the compiler of step 2 is missing. Without it you could end up with an
   app that lists servers and cannot play.

5. Put the app in the Applications folder of your user and open it. If an older `VI-MP.app` is there, move it to the
   Trash first.

   ```sh
   ditto -x -k dist/VI-MP-Launcher-*-preview.zip ~/Applications
   open ~/Applications/VI-MP.app
   ```

This builds the app for the Mac only. The part of VI:MP that goes inside the game is a Windows program, and it builds only
on Windows ([BUILDING.md](BUILDING.md)). The app downloads the official one in the next step, and checks it against the
checksums of its release.

## 3. Join a server

1. Pick a server in the list, or add one by its address.
2. The first time the button says **Get the VI:MP client**. Press it, look at the version it offers and press **Download
   client**. It must be **0.4.0-beta.1 or newer** to work with WinMac.
3. The button now says **Play with WinMac** (or **VODKA / WinMac**). Press it. If the app does not find WinMac or your
   game, it asks for their folders.
4. macOS may ask whether VI:MP can open Downloads or another folder. Press **Allow**: the game waits for that answer. It
   asks again after each update of the app.
5. Wait. The game's window opens, passes the start screens by itself and puts you on the server.

The graphics are WinMac's: press F10 (fn + F10 on a Mac keyboard) in the game. The other keys are in
[PLAYING.md](PLAYING.md#in-the-game). For now every Mac player is called "VI-MP Mac".

## Update

- **The app, downloaded:** download the new zip and replace the app.
- **The app, built by you:** move the old app to the Trash, run the lines below, and repeat steps 4 and 5 of option B.

  ```sh
  cd ~/VI-MP
  git pull
  ```

- **The client inside the game:** close the game, then **Settings > Check client version**. When a server asks for
  another version, the same button shows up on that server.

## If something fails

| What you see | What to do |
|---|---|
| `A Play-enabled preview requires x86_64-w64-mingw32-gcc` | Repeat step 2 of option B, in the same Terminal window you build in |
| `xcrun: error` or `swiftc` not found | Repeat step 1 of option B |
| "This build can browse servers; Play needs the native NUI package" | The app was built without the helper. Build it again with `VIMP_MACOS_WITH_NUI=1` |
| "Neither VODKA for macOS nor WinMac was found in that folder" | Choose the folder that holds `WinMac.app` with everything it came with, not the app moved elsewhere |
| It stays on "Starting game" | Look for a macOS question behind other windows. If you said no before: **System Settings > Privacy & Security > Files & Folders** |
| The game stays on the loading screen | Look at the client version in Settings. 0.3.10-beta.2 and older do not work with WinMac |
| "The server requires a different VI:MP client version" | Close the game and press **Check client version** on that server |
| Something else | Check first that the game starts from WinMac alone. Then [open an issue](https://github.com/VI-MP/VI-MP/issues) with your Mac, macOS, WinMac, app and client versions |

Each time you press Play, the app makes a folder in `~/Library/Application Support/VI-MP/Play`. The newest one has the
logs: `runtime.log` (WinMac), `nui-host.log` (the servers' menus) and `vimp*.log` in `mods` (VI:MP). Read them before you
share them: they can hold your user name and folders.

## Remove it

Move `VI-MP.app` to the Trash, and the `VI-MP` source folder if you built it. The client it downloaded and the logs are in
`~/Library/Application Support/VI-MP`. Your game, WinMac and your saves are not touched: VI:MP plays on a copy.
