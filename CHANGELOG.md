# Changes

## 0.2.0

- **The American PC disc** (`bblit2.exe` 1.0.3.0; English, French, Spanish) works too. The launcher recognises which disc it is.
- Both discs can be installed side by side; "Game files" in the setup switches between them. Each has its own saved games, because the levels differ; keys and settings are taken over once.
- A `.cue` file that names another image works when the image beside it has the `.cue` file's own name.
- **Full models at every distance** (Modern; "full models" in the advanced settings): the original changes to coarser models early on, which made coins look double, carrots vanish or stand in the wrong place, and enemies lose hands, feet and what they carry.
- Things that move all the time no longer appear late at the edge of the picture.
- **Distant huts, crates, carrots and coins** are there from afar; many only appeared when you came close. The sky and the things of a new area are there in the first picture.
- **Shadows and footprints** move as smoothly as everything else; they flickered.
- **Smooth motion:** textures no longer bend while the camera moves, no areas of a wall across the picture for a moment, no black edges in fast camera turns, no picture between two camera positions at a cut, and screen fades keep their colours.
- **Walls beside the camera** no longer change their brightness or lose their pattern for a moment.
- **Patterns in dark or coloured rooms, under water and during a fade** are no longer bent, a mistake of the original (Modern).
- **The game no longer hangs in the plates game** of the Arabian age, a mistake of the original: a plate that was just disappearing could be told something it does not know, and the game then stood still for ever. This repair is on in "Original" too; "repair freezes" in the advanced settings switches it off.
- **Digits, energy bars, clock, mirrors and crosshair** show the disc's own pixels, all of one size (Modern; with "sharp letters"). The original stretches these pictures when it loads them, so outlines were thick in one place and thin in another. A thin orange line under a full bar is gone too.
- **Black gaps in caves and houses** are filled: where a room has several openings, the original often drew only what lay behind the first (Modern). Best seen in the cave of the Arabian boss.
- What you smashed or collected is gone from afar too when you come back into a level.
- If the game should ever stand still, its window closes at the first try, and the log says where it stood. The places where the original stands still on purpose end with a message.
- **Windows: the build works in long folders too**, for example when the zip was unpacked in Downloads. It stopped with "FileNotFoundError", because Windows allows 259 characters in a path. The build files then go to `%LOCALAPPDATA%\reGranwich`; what was already downloaded is kept.
- B goes back on every page of the pause menu, the level tips included.
- B on a controller is B again where a level locks the pause menu, and the press that closes the pause menu no longer reaches the game.

### Known limits

- Nobody has played the game from start to end yet. In the European edition 35 of 45 levels have been finished by hand; the American edition has been compared with the original, but not played through.
- Other discs than the European re-release and the American one are refused by name.
- With two players there is no longer view: distant scenery and characters appear as late as in the original.
- On screens wider than 21:9 there are black bars at the sides, also in a window pulled to another shape while playing.
- Under Wayland the desktop decides on which monitor a window (not fullscreen) opens.
- At some places the level ends inside the wide picture, and its left or right edge stays black.
- Some white clouds have light blue crowns.

## 0.1.0

The first version. It plays the European PC re-release (`bblit2.exe` 1.0.3.0) from your own disc, on Linux and Windows.

### The game

- The game runs natively, for one or two players, in the languages of the disc. It plays without the original program, which only the build reads.
- **Original** is the game as it was. **Modern**, the choice at the first start, adds the improvements below. Nearly every point can be switched in the pause menu: options, "more settings".
- Saved games are in the game's own format.

### Launcher

- It opens at every start, takes the place of the game's old menu, and is back when you leave the game. The pictures and letters come from your disc.
- All of it works with a controller alone, the choice of the disc included; also with keyboard or mouse. In the six languages of the disc.
- Keys and controller buttons, volumes, picture settings and language are set here; the pause menu shows the same settings.
- After the first build it asks once whether to delete the build files, which take 4 to 5 GB. The original program is one of them; a later update then asks for the disc once more.

### Picture

- Wide picture in the shape of your screen, up to 21:9: more to see at the sides, the panels in the corners of the screen, nothing stretched. Without it: the original's 4:3.
- Smooth motion at your monitor's frame rate, or at a limit from 30 to 320, or without one. The game itself keeps its 30 steps a second.
- A longer view: distant scenery and characters are there earlier. Far characters stand still until you come closer. What turns out
  of the edge of the picture stays until it is gone.
- Smoother edges, cleaner textures, sharp letters, and a brightness nearer to the PlayStation version.
- Fullscreen without changing the monitor's mode, also with Alt+Enter. The picture is drawn at the size of the window or at 480 to 2400 lines. The window opens as you left it, fullscreen on the monitor the launcher is on.

### Controllers

- A controller works at once and can be connected while the game runs; when it is unplugged the game pauses.
- The left stick walks and runs, the right stick turns the camera the way it is pushed (the other way round with "reverse camera"), Start opens the pause menu.
- Help texts show the buttons of your controller, or the keys while you use the keyboard.
- A second controller for the second player, whose character can move as far as the wide picture goes.
- A jump pressed just before landing counts.

### Known limits

- Nobody has played this version from start to end. If something looks or plays wrong, please open an issue.
- Other editions, such as the USA one, are recognised but not supported.
- With two players there is no longer view: distant scenery and characters appear as late as in the original.
- On screens wider than 21:9 there are black bars at the sides, also in a window pulled to another shape while playing.
- Under Wayland the desktop decides on which monitor a window (not fullscreen) opens.
- In the distance a coin can appear twice, and some carrots show loose pieces.
- At some places the level ends inside the wide picture, and its left or right edge stays black.
- Some white clouds have light blue crowns.
