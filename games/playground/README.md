# Odyssey Playground

The `games/playground/` directory contains Odyssey Playground, one app that holds small
games for Odyssey trackers. It draws a lagoon behind the glass of the player's screen,
and any number of people can play. Choose **Play** to pick a game:

- **Skim** is a 60-second round. Targets float, sink, hide behind pillars, or show only
  in the water's reflection.
- **Steady** gives each player ten shots at their own ringed plate. Rings score from 1
  to 10. The round ends when everyone has shot, or when nobody has shot for 30 seconds.
  Plates are sized from the calibrated screen and the player who stands farthest away.
  Players share a plate only when their own would be too small.

It is a separate Cargo workspace built on Bevy, so Odyssey Desktop does not depend
on Bevy.

## Run the game

On Linux, the `games` development shell provides the compiler and the audio, window,
and graphics libraries. From the repository root, run:

```sh
cd games/playground
nix develop ../..#games --command cargo run
```

The game has not been built on Windows or macOS.

The game connects to Odyssey Desktop when it is running and calibrated. Without a
tracker, play with the mouse, and press **A** and **D** to lean.

Ray tracing needs a GPU and driver with ray query support. The game uses plain
rendering on other GPUs. To log how long the GPU spends on each frame, add `-- --timing`
to the command.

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
