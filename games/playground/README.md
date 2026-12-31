# Odyssey Playground

The `games/playground/` directory contains Odyssey Playground, one app that holds small
games for Odyssey trackers, and a shooting range. Skim and Steady take place in a lagoon
behind the glass of the player's screen. Any number of people can play. Choose **Play**
to pick a game, and press **Esc** to leave it:

- **Skim** is a 60-second round. Targets float, sink, hide behind pillars, or show only
  in the water's reflection. A group gets more targets, but none behind the pillars.
- **Steady** gives each player ten shots at their own ringed plate. Rings score from 1
  to 10. The round ends when everyone has shot, or when nobody has shot for 30 seconds.
  Plates are sized from the calibrated screen and the player who stands farthest away.
  Players share a plate only when their own would be too small.
- **Dungeon** is a run through five dark rooms that everyone plays together. Each tracker has
  a gun light. Clear a room, shoot one of three prizes, and shoot a door to choose the next
  room. When a ring closes around an attacker, shoot the attacker to stop it. The group
  shares its hearts, and starts with five. The jailer waits in the last room. Break the three
  locks on its cage, and then shoot its head. The rooms are different in every run.
- **Sewer** is a run through five dark tunnels, with the same prizes, hearts, and rings as
  Dungeon. Rats come out of the pipes, roaches crawl on the arch, and worms rise where rings
  spread on the water. Shoot a grate to choose the next tunnel. The giant worm waits in the
  last one.
- **Shotgun** shows how shot spreads and drops. Choose buckshot, birdshot, or a slug, and
  shoot two shells at each of four targets at different distances. Every pellet flies on its
  own, with gravity and air drag. After each shot you see the holes, the pattern width, the
  drop, and the flight from the side. Pellets inside the 30-inch circle score. Choose
  **Clays** instead to shoot at 15 flying clays from five stands. Each stand throws one clay
  and then a pair, and a ring closes around a trap before it throws. Shot needs time to
  arrive, so aim ahead of a clay. After each shot you see the lead it needed and the lead you
  gave it.
- **Range** is an indoor and an outdoor range for practice. It has no score to beat and no
  time limit. See [Shoot on the range](#shoot-on-the-range).

It is a separate Cargo workspace built on Bevy, so Odyssey Desktop does not depend
on Bevy.

## Run the game

On Linux, the `games` development shell provides the compiler and the audio, window,
and graphics libraries. From the repository root, run:

```sh
cd games/playground
nix develop ../..#games --command cargo run
```

The game has not been built on macOS.

The game connects to Odyssey Desktop when it is running and calibrated. A tracker joins with
its first aim at the screen, and leaves a minute after its last. To play with the mouse,
turn on **Mouse joins as a player** in the settings. While no tracker plays, press **A** and
**D** to lean.

A game waits while nobody can play it, such as when a battery is empty. After two minutes, it
goes back to the menu.

## Change the graphics

The game starts with **Low** graphics on a GPU that is part of the processor, with **Medium**
on a graphics card without ray tracing, and with **High** on one that has it. To change this,
choose **Settings**, and then **Graphics**. **Graphics quality** sets all of these at once:

| Setting | Low | Medium | High | Ultra | Effect |
|---|---|---|---|---|---|
| Resolution | 720p | 1080p | 1440p | Full | The most lines of pixels that the scene is drawn with. A display with more of them shows it enlarged. Texts and crosshairs always use every pixel. |
| Anti-aliasing | FXAA | SMAA | SMAA | SMAA | Smooths edges. |
| Shadows | Low | Medium | High | Ultra | Makes the edges of shadows softer and more exact. |
| Ambient occlusion | Off | Low | High | Ultra | Darkens corners and gaps. The lagoon doesn't use it. |
| Bloom | On | On | On | On | Lets bright things glow. Creatures that glow in the dark are harder to see without it. |
| Ray tracing | Off | Off | Medium | High | Draws the lagoon with real reflections and light in the water. It needs a GPU and driver with ray query support. |

If the game doesn't run smoothly, lower **Resolution** first. **V-Sync** and **Frame rate
limit** hold the game back on purpose. **Show frame rate** shows how many frames the game draws
in a second.

To log how long the GPU spends on each part of a frame, add `-- --timing` to the command.

## Choose the screen

With one calibrated screen, the game plays on it. With several, the game asks which
screen it is on when it starts, and remembers the answer. A screen that is calibrated
later does not interrupt the game. To change the answer, choose **Connection**, and then
**Change screen**. A tracker that aims at another screen has no crosshair here, and its
shots do not count.

The game takes two arguments:

| Argument | Effect |
|---|---|
| `--odyssey-screen <id>` | Plays on the screen with this id, from 0 to 5. Id 0 is **Screen 1** in Odyssey Desktop. The argument wins over the remembered answer. |
| `--odyssey-display <name>` | Opens on the monitor that the operating system knows by this name, such as `DP-1`. |

To run two games at once, start one for each screen, each in its own terminal:

```sh
nix develop ../..#games --command cargo run -- --odyssey-screen 0
nix develop ../..#games --command cargo run -- --odyssey-screen 1
```

The two games share their settings file, and the last change wins.

Trackers also work with **Full screen** off, except on Wayland, which doesn't tell the game
where its window is.

## Shoot on the range

The bars at the bottom of the screen hold every control. A shot, a click, or the key
shown on the button works each one.

| Control | Key | Effect |
|---|---|---|
| Paper, Steel | X | Paper shows a scored B27 target, the hits of each tracker, and the size of their group. Steel targets stand up by themselves. Shoot the red ones and leave the blue ones. |
| 3 yd, 7 yd, 15 yd | 1, 2, 3 | Sets the distance of the paper target. |
| Match my distance | R | Moves the paper target as the player walks, so that it always looks the same size to them. It is available with a tracker while **True size** is off. |
| Indoor, Outdoor | F5 | Changes the range. |
| Day, Night | F6 | Turns the lights off at night. Each tracker then has a flashlight. |
| True size | T | Draws the range from the player's eye, so that a target looks as large as a real one at that distance. |
| Crosshairs | F3 | Shows the crosshairs. |
| Zero target | F4 | Shows a target at the center of the window. |
| Clear | F2 | Removes the holes. |
| Hide | F1 | Hides the controls. |

**Zero** waits 3 seconds, and then zeroes that tracker at the center of the window. Several
trackers can be zeroed at the same time.
**Undo zero** goes back to the tracker's saved zero, or removes the zero if none is saved.
The period key fires a test shot.

## Play with simulated trackers

To test without hardware, run the simulated hub in another terminal. Use the default
development shell for it, from the repository root:

```sh
nix develop --command cargo run -p odyssey-hub --features sim -- \
  --sim --no-discovery --temp-config
```

Close Odyssey Desktop first, because only one hub can run at a time. To plug in
trackers, aim, and shoot, run a scenario with `odyssey-sim-control`:

```sh
nix develop --command cargo run -p odyssey-desktop --features sim,ui-automation \
  --bin odyssey-sim-control -- --sim --scenario <file>
```

`odyssey-sim-control --help` lists the commands. A delay inside a scenario moves the
simulator's clock ahead without waiting, and the hub misses reports sent that way. To
shoot during a game, run one scenario for the aim, wait, and run another for the
shot.

## Test the rules

The tests replay rounds without a window or a GPU:

```sh
cd games/playground
nix develop ../..#games --command cargo test
```

After you change a rule on purpose, set `UPDATE_EXPECT=1` for that command and review
the difference.

The [game design rules](../../docs/design/games.md) explain the sizes, colors, and
behavior the game follows.

## Build the models

The scripts in `models/` build the models of the dungeon and the sewer.
[Game assets](../../docs/design/game-assets.md) explains how to build, view, and load them.

## Release the game

The [release workflow](../../.github/workflows/playground-release.yml) builds zip files
for Windows and Linux that Odyssey Desktop can install. The Linux build needs glibc 2.35
or newer. Set `version` in `Cargo.toml`, merge the change, and push a tag named
`playground-v<version>` on the merged commit.

## Credits

The outdoor range uses these CC0 assets from [Poly Haven](https://polyhaven.com):

- Aerial Grass Rock by Rob Tuytel (`grass.jpg`, `grass_normal.jpg`)
- Forest Ground 01 by Rob Tuytel (`dirt.jpg`, `dirt_normal.jpg`)
- Kloofendal 48d Partly Cloudy (Pure Sky) by Greg Zaal and Jarod Guest (`sky.hdr`)
