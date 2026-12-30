# reGranwich

![reGranwich: Bugs and Taz at the drum game, in widescreen](docs/drums-widescreen.png)

*Time is broken. The repair crew is one rabbit with a plan and one devil with an appetite.*

reGranwich is a native port of **Bugs Bunny & Taz: Time Busters** (PC) for Linux and Windows. It runs without Wine and
without the original program: that one is needed once, from your own disc, for the build. Play it as it was, or in widescreen at your
monitor's refresh rate, with real controller support and a launcher you never have to put the controller down for.

## Taz brings nothing. You bring the food

reGranwich contains **no part of the game**: no original code, no game files, no sounds. You bring your own disc, the
launcher whirls once through it and builds the port on your computer:

- your own copy's program is decompiled and translated into the game's code, right there on your machine;
- the game's files are copied from your own disc, but not its program: what the port needs of it, its tables and texts, goes into
  a data file made on your machine. The program itself lies with the build files and goes when you delete them.

Nothing from the game is downloaded, and nothing from the game is in this repository or in the release files.

## What the whirlwind left standing

- **Two looks:** **Original** is the game as it was, only without a freeze that ended it for good. **Modern**, the choice at the first start, adds the improvements.
  Nearly every one can be switched on its own: in the launcher, or in the pause menu under options, "more settings".
- **Wide picture, in the shape of your screen up to 21:9:** more to see at the sides, nothing stretched, the panels in the corners where they belong.
- **Smooth motion** at your monitor's frame rate. The game itself keeps its 30 steps a second, however fast Taz spins.
- **A longer view:** distant things are there earlier, and what turns out of the picture stays until it is really gone.
- **Smoother edges, cleaner textures, sharp letters,** and a brightness nearer to the PlayStation version.
- **Fullscreen** with Alt+Enter at any time, drawn at the size of your window or at 480 to 2400 lines.
- **Controllers:** plug one in while you play. The left stick runs, the right stick turns the camera, and the help texts
  show the buttons of the controller you hold. A jump pressed a moment too early still counts.
- **Two players:** one rabbit, one devil, a second controller, no excuses.
- **The launcher is the menu:** players, saved games, controls, video, sound and language, laid out like the game's own old
  menu. It works with the controller alone, the keyboard or the mouse.
- **Saved games** in the game's own format, written whole or not at all: a full disk or a power cut leaves the old one alone.

What it cannot do yet stands in [CHANGELOG.md](CHANGELOG.md) under "Known limits".
Something wrong? Please open an issue: <https://github.com/MissingTheDao/reGranwich/issues>

## Before you spin

- **The game:** the PC version on CD, `bblit2.exe` 1.0.3.0: the European re-release (English, French, German, Spanish,
  Italian, Dutch) or the American disc (English, French, Spanish), as a disc, a disc image (`.cue`, `.bin`, `.iso`) or a
  folder with its files. Other editions are not supported; the launcher says so when you try one.
- **The computer:** 64-bit Linux (glibc 2.31 or newer) or 64-bit Windows, and a graphics card with Vulkan.
- **For the build,** once:
  - an internet connection: about 1.2 GB of downloads; the tools come from their official sites and are checked by their
    checksums
  - 7 GB of free disk space
  - 6 GB of memory
  - on Linux `python3` and `curl`, which most distributions have

## Three turns and you are in

1. **Windows:** unpack the zip into a folder of your own (not `Program Files`) and start `regranwich.exe`. The program is
   not signed, so Windows may ask at the first start: "More info", then "Run anyway".

   **Linux:** make the AppImage executable and start it.
2. Show the launcher your disc, disc image or folder.
3. Let it work: a few minutes on a fast computer, about half an hour on a small one. Eat something. Taz would.

## Where he buried everything

- **Windows:** in the folder `regranwich-data` beside the launcher. When the path of that folder is long, or has a space
  or a special letter in it, the build works in `%LOCALAPPDATA%\reGranwich` or `C:\ProgramData\reGranwich`.
- **Linux:** in `~/.local/share/regranwich`, plus an entry in the app menu. An empty file `portable.txt` beside the AppImage
  keeps it in `regranwich-data` there instead, without the entry.
- **With both discs:** the American version has its own files, game and saved games in the folder `usa` in there; the European one stays
  where it was. Settings and keys are taken over once, saved games are not, because the levels differ.
- Programs, `PATH` and the registry of your system are left alone.
- **Cleaning up after the whirlwind:** the tools of the build take 4 to 5 GB and are used again by later updates. After the
  first build the launcher asks once whether to delete them; later it is under Setup, Game files, "Delete build files".
  The game stays; an update downloads them again and asks for your disc once more.

## Another round (updating)

- **Windows:** close reGranwich and unpack the new zip over the old folder. Saved games, settings, the files of your disc
  and the built game are kept.
- **Linux:** replace the AppImage with the new one.
- The launcher sees by itself whether the game has to be built again. It then works with what is already there.

## How the spin works

The game's own code is decompiled and translated to Rust on your machine, from your own exe; the window, picture, sound,
input and files are written by hand. Every build step is in `tools/release/build_game.py`. The exe, game data, decompiled
code and recordings are never part of this repository.

```
port/                Cargo workspace: render (window, picture, sound, input, the runner), sim (the game's side),
                     import (disc and exe), launcher, tb-formats
shared/              this project's shared code, each folder with its origin (VENDORED)
tools/decompile/     the lists and scripts for decompiling the game's exe
tools/game/          this game's tables for the translator, the editions, the reference patches
tools/release/       building the game, the public tree and the packages
```

## Testers wanted

We can only try this on a few computers. If you have an NVIDIA card, Windows 10, a Steam Deck or a controller we don't know, tell us how it runs: [open an issue](https://github.com/MissingTheDao/reGranwich/issues) with your system, graphics card, controller and the newest log. "Everything works" helps us too. The log can contain folder names with your user name, so please have a look at it first.

## How it was made

reGranwich was written mostly by AI (Anthropic's Claude and a local language model) under the direction of its maintainer,
who sets the goals, tests the builds and decides what ships. The game is checked against the original playing the same
recorded input.

## Credits and licences

- **reGranwich:** MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`).
- **BBLIT-Remaster** by InLineR495 (MIT): the fixes and options follow it. <https://github.com/InLineR495/BBLIT-Remaster>
- **SMAA** by Jorge Jimenez, Jose I. Echevarria, Belen Masia, Fernando Navarro and Diego Gutierrez (MIT): one of the ways to smooth edges. <https://github.com/iryoku/smaa>
- **SDL3** (Zlib licence) is in both packages. Its texts, and those of the Rust libraries inside the programs: `LICENSES-SDL3-ZIG.txt` and `LICENSES-RUST.txt`.
- **The AppImage runtime** (MIT), with libfuse (LGPL 2.1), squashfuse and other libraries in it, begins the Linux package: `LICENSES-APPIMAGE.txt`.
- **Downloaded by the launcher, not included:** Ghidra (Apache 2.0), Eclipse Temurin (GPLv2 with the Classpath Exception), Rust (MIT / Apache 2.0), on Linux Zig (MIT), on Windows Python (PSF
  License), llvm-mingw and CMake.

Bugs Bunny, Taz, Looney Tunes and all related characters and names are trademarks of Warner Bros. reGranwich is a fan project, not affiliated with or endorsed by Warner Bros., Infogrames or the
game's makers.
