# Game assets

This page covers the models, textures, clips, and sounds that the Bevy games use. It extends
[Games](./games.md), which has the rules for play, players, ParaLXR, and light.

Two games in the Playground share these assets.

- **Sewer** is a run through dark tunnels. Rats, cockroaches, and worms come out of pipes, side
  passages, and the water. The gun light is almost the only light. [Sewer tunnels](#sewer-tunnels)
  has the rules.
- **Dungeon** is a roguelike. The game builds rooms from a kit, and they differ in every run. The
  players clear a room, pick one of the prizes on the pedestals, and shoot a door to choose the
  next room. [Dungeon rooms](#dungeon-rooms) has the rules, and the [jailer](#jailer) is in the
  last room.

Values marked "starting value" have not been tested with players at a real screen.

## Look

- Build simple shapes with cut or rounded edges, and give them rich materials. The beam puts a
  highlight on every edge. A sharp edge gets none and looks like a placeholder.
- Give each creature an outline that a player recognizes from its shadow alone.
- Make the creatures lighter or more colorful than the stone behind them. A dark rat on dark
  brick disappears, even in the beam.
- Make eyes from the `eye` material, a rounded mirror. Some part of it always faces the light, so
  eyes shine as soon as the edge of a beam reaches them. They do not glow without a beam.
- Give stone and brick wet patches, which are smooth. They glint when the beam moves over them.
- Use glowing materials only for things that lead the player: `fungus` in the sewer and `ember` in
  the dungeon. Keep each one small, so that the beam stays the brightest light.
- Leave out blood and torn bodies. Creatures fall over, sink, or flatten. The skeleton falls apart.

## Size and place

- Model in meters at the real size of the scene. Small animals are larger than real ones: the rat
  is 0.6 m long without its tail, and the cockroach is 0.5 m long without its feelers.
- Put creatures that walk on the floor at least 3.4 m behind the glass. On a 16:9 screen, the floor
  is below the edge of the screen until there. This is computed from the design eye, which is 2 m in
  front of a screen that is 1.6 m wide and 0.08 m above its center, and from a floor 1.35 m below the
  center. Closer creatures need a ledge, a wall, or the air.
- Face creatures toward the player, which is +Z in the game.

## Models for ParaLXR

- Put something near in front of something far. Ribs, columns, barrels, and the edge of an alcove
  move against the wall behind them when the player leans.
- Close every room. The player sees behind objects, and a gun light reaches far. Continue the
  sewer until its `end` piece, and put a ceiling and walls around every dungeon room, also behind
  the glass on the player's side.
- Slant a side passage away from the player, and keep the stones around it flush with the wall. When
  the `passage` piece starts 5 m behind the glass, it shows 1.1 m of its depth from the middle of
  the screen and all 2.4 m after a lean of 0.9 m. At a right angle it would show 0.5 m and 0.8 m,
  which is too little to hide a rat.
- Do not hide a creature that must be shot behind something when two or more people play. The view
  holds still then, and nobody can lean.
- Give thin parts, such as wings and leaves, two sides. Do not use pictures of objects on flat
  cards. They turn into lines when the player leans.

## Creatures

Each creature is one skin that bends over a skeleton. Its body is sculpted from soft pieces that
melt into each other, so joints have no seams. Fur, folds, and cracks are painted into its own
textures. Eyes, teeth, and claws are separate meshes on the same skeleton.

### Hurtboxes

Shots hit invisible hurtboxes, never the skin. Bevy tests a shot against the shape that a skin had
before it was animated, so a shot at a moving head would miss.

- A hurtbox is a node without a mesh. It hangs on a joint and follows every clip.
- Its extras name the part that was hit, for example `{"hurtbox": "head", "shape": "capsule",
  "radius": 0.07, "half": 0.02}`. The capsule stands along the Y axis of the node, and `half` is the
  distance from its center to the middle of each cap. A `box` reaches from -1 to 1 on every axis.
  The scale of the node flattens both, for wings and shields.
- Keep hurtboxes close to the body, and a little larger on legs and tails, which are hard to hit.
  Aim to cover at least nine tenths of each body, seen from the player (starting value). Whiskers,
  feelers, and the part of the worm under water have none.
- Names of parts stay the same when a model changes.
- The kits have no hurtboxes. The game adds a box for each door, each prize, and each thing that
  breaks. It tests all other shots at a room against the meshes.
- A shot from a tracker arrives late, up to 0.3 seconds after the trigger broke. The game tests it
  against the places that the hurtboxes had at that moment.

`src/dungeon/hurtbox.rs` reads the extras and tests a shot against them.

### Files

| File | Size | Clips | Use |
|---|---|---|---|
| `rat.glb` | 0.6 m long | `idle`, `run`, `die` | Runs along the walkways and leaves the pipes |
| `roach.glb` | 0.5 m long | `idle`, `run`, `die` | Crawls on the arch of the tunnel, in groups |
| `worm.glb` | 1.3 m tall | `idle`, `rise`, `attack`, `die` | Rises from the water. Its origin is on the surface |
| `spider.glb` | 0.9 m wide | `idle`, `walk`, `attack`, `die` | Dungeon. Hangs from the ceiling, and drops to the floor when it wakes |
| `bat.glb` | 1.1 m wide | `fly`, `die` | Dungeon. Its origin is in its body |
| `slime.glb` | 0.8 m wide | `idle`, `hop`, `die` | Slow target. It splits into two smaller ones |
| `skeleton.glb` | 1.7 m tall | `idle`, `walk`, `attack`, `die` | Guard. Its `shield` can stop shots |
| `jailer.glb` | 2.6 m tall | See [Jailer](#jailer) | Boss of the last room of the dungeon |
| `chest.glb` | 0.9 m wide | `closed`, `open`, `wake`, `bite`, `die` | Treasure, or a mimic |

Clips move a creature in place, and the game moves it through the room. All clips except `rise`,
`attack`, `die`, `closed`, `open`, `wake`, `bite`, `slam`, `sweep`, and `stagger` repeat. Every clip
sets every part that moves, so the game can start any clip after any other.

### Jailer

The jailer is an ogre whose head is locked in a cage. It carries a lantern and fights with a giant
key. `src/dungeon/rules.rs` holds the rules of the fight. Its numbers are starting values that have
not been tested with players. The group brings its hearts and prizes from the rooms before it.

1. The room is dark, and the jailer sleeps. Players hear it snore and look for it with their beams.
   The first shot wakes it, or it wakes by itself after 20 seconds.
2. Three brass locks hold its cage shut, and they shine in a beam. Each one breaks after 4 hits.
   Shots at the cage do nothing, and shots at the body score a few points.
3. The jailer walks up to the players and attacks with the key. A ring closes around the key for
   about 1.6 seconds. Two hits on the key stop the attack. Otherwise the group loses a heart. The
   time between attacks gets shorter as the locks break.
4. Every lock that breaks makes it stagger, which also stops an attack. When the last one breaks,
   the cage falls off. The jailer is beaten after 16 hits on the head.
5. A shot at the lantern puts it out. The jailer staggers, but from then on only the beams show
   where it is.

Locks and the head take as many times more hits as there are players when the fight starts. An
attack takes one more hit than there are players at that moment, so the group can still stop it
after someone leaves. All of these numbers and times also follow the [pace](#pace) of the group.

| Clip | Length | Contents |
|---|---|---|
| `sleep` | 4 s | Stands bent over with its eyes closed, and snores |
| `wake` | 2.4 s | Opens its eyes, straightens up, and roars from 1 s |
| `idle`, `walk` | 3 s, 1.5 s | Holds the lantern up |
| `slam` | 2.1 s | Raises the key, holds it, and hits the floor at 1.68 s |
| `sweep` | 2 s | Turns away, and swings the key across from 1.4 s |
| `stagger` | 1.3 s | Reels back, and shows all three locks |
| `die` | 2.4 s | Falls to its knees at 0.84 s, and onto its belly at 1.8 s |

- Every clip holds every joint, also the ones that it does not move. To move or hide `lock_0` to
  `lock_2`, `cage`, or `glow`, first remove `AnimationTargetId` and `AnimatedBy` from its joint.
- To drop a lock or the cage, take its joint out of the skeleton, and remove its hurtbox.
- Put a point light at the hurtbox `lantern`, and remove it together with `glow`. The game uses
  20,000 lm (starting value), which shows the jailer and leaves the rest of the room to the beams.
- The parts of its hurtboxes are `head`, `cage`, `lock_0` to `lock_2`, `lantern`, `key`, `body`,
  `arm`, and `leg`.
- The raised key reaches 2.91 m, just below the beams of the ceiling. Do not make the jailer larger
  in a room of the kit.

## Sewer kit

`sewer.glb` holds one scene for each piece. Tunnel pieces are 4 m long, start at their near edge,
and run away from the player. The tunnel is 4.8 m wide and 3 m high. Its water is 0.22 m below the
walkways.

| Scene | Contents |
|---|---|
| `straight` | Plain tunnel |
| `pipes` | Tunnel with three open pipes. `spawn_0` to `spawn_2` are places inside them |
| `passage` | Tunnel with a side passage on the right. `spawn_0` is hidden until the player leans left |
| `end` | Wall with a barred outlet. It stands at the far edge of the last piece |
| `fork` | The same with two outlets, for a choice between two ways |
| `pipe_run`, `ladder`, `nest` | Go on a wall. The `valve` of the pipes turns |
| `fungus`, `rubble`, `barrel`, `crate` | Go on the walkways |
| `splinters` | Eight pieces of a broken barrel or crate |

The game does not use the `ladder` yet.

The `water` of the tunnel pieces and of `end` is a sheet of its own, so that the game can move its
texture. The grates `grate_0` and `grate_1` turn on a hinge. Open them toward the player, because
the pipes behind them are round.

## Sewer tunnels

A run has four tunnels and then the giant worm. The sewer follows the rules of the
[dungeon rooms](#dungeon-rooms), and `src/dungeon/run.rs` holds both. This section lists the
differences. `src/dungeon/sewer.rs` holds the places of the pieces and the creatures. All numbers are
starting values that have not been tested with players.

- Creatures follow the tunnel and not the lanes of the dungeon. Rats keep to the walkways,
  roaches crawl on the arch, and worms rise in the channel.
- When a tunnel is clear, the fungus lights it up. The prizes float up on three barrels.
- Rings spread on the water for a second before a worm rises, and they are visible without a beam.
  With reduced motion, one ring stands still instead, and there are no drops.
- Two grates in the far wall lead on. The fourth tunnel has only the one to the giant worm.

| Tunnel | Creatures |
|---|---|
| Rats and roaches | Two thirds rats, one third roaches |
| Roaches and worms | Two thirds roaches, one third worms |
| Worms and rats | Two thirds worms, one third rats |
| The giant worm | The giant worm with rats and roaches |

A tunnel holds at most four worms. Roaches replace the creatures that find no place.

| Creature | Hits | Behavior |
|---|---|---|
| Rat | 1 | Sleeps on a walkway, in a pipe, or in a side passage. Leaps at the players |
| Roach | 1 | Waits on the bricks. Leaps off the wall |
| Worm | 3 | Hides under water. After an attack, or a hit that stops one, it dives, and rises elsewhere after rings on the water |
| Giant worm | 24 for one player, and 12 more for each further player | The same. An attack takes one more hit to stop than there are players |

The game draws rats at 1.6 times the size of their model, and roaches and the giant worm at 1.8 times.
Smaller ones are hard to see across the tunnel.

The prizes are those of the dungeon without the `key`. The sewer also offers `fungus`, which makes
every gun light 30% wider, up to two times.

## Dungeon kit

`dungeon.glb` holds one scene for each piece. A room is made of cells of 4 m by 4 m, and it is
3.2 m high. Floors have their origin in the middle of a cell. Walls have it in the middle of the
edge of a cell, and face the room.

| Scene | Contents |
|---|---|
| `floor`, `ceiling` | One cell. The ceiling goes 3.2 m above the floor |
| `wall`, `niche`, `doorway` | One edge of a cell. All three fit in the same place |
| `door`, `gate`, `stairs` | Go in a `doorway`. `leaf_left` and `leaf_right` turn, and `gate` moves up |
| `column`, `sarcophagus`, `brazier`, `pedestal`, `banner`, `bones` | Furniture. The `lid` of the sarcophagus slides |
| `spikes` | Trap for one cell. Lower `spikes` by 0.6 m to hide them |
| `pot`, `barrel`, `crate` | Things to break |
| `shards`, `splinters` | Pieces of broken pots, and of barrels and crates |
| `heart`, `potion`, `key`, `coin`, `scroll` | Prizes. `prize` in `niche` and `pedestal` is the place for one |

The game does not use the `stairs` and the `spikes` yet.

Hide the `coals` of a brazier until the room is clear. `flame` is the place for its light. The lit
braziers show the prizes and the doors to every player. They stand behind the prizes, so the game
adds a light near the glass that has no visible source.

## Dungeon rooms

A run has four rooms and then the jailer. `src/dungeon/run.rs` holds the rules. All numbers are
starting values that have not been tested with players.

1. Every creature is in the room from the start, asleep in the dark. The beams find it. It wakes when
   it is shot, or by itself after a while, so nothing appears out of thin air.
2. Creatures walk on lanes that lead to the eye, so each one keeps its place on the screen. The
   furniture stands beside the lanes. Creatures wait behind each other, and attack in turns.
3. A ring closes around an attacker for 1.6 seconds. Any hit stops the attack. Otherwise the group
   loses a heart. One creature attacks at a time, or two when two or more people play. Each kind
   makes its own sound when its ring appears. The ring stays at the edge of the screen when the
   attacker is outside it.
4. When the last creature falls, the braziers light up and three pedestals rise. The first shot at a
   prize takes it for the whole group, and the others sink.
5. Two doors show what lives behind them. The fourth room has only the gate to the jailer.
6. After 30 seconds without a choice, the game takes the first prize or the first door. A run
   whose players do not shoot then ends by itself. While nobody can play, it waits instead, as
   every game does.

`within_room` in `src/window.rs` limits how far the view moves in a dark room, so that every
attacker, every door, and the jailer stay on the screen. A test checks this for windows from 9:16 to
32:9 and for every place where a player can stand.

| Room | Creatures |
|---|---|
| Spiders and bats | Two thirds spiders, one third bats |
| Slimes and bats | Two thirds slimes, one third bats |
| Skeletons and spiders | Two thirds skeletons, one third spiders |
| Treasure and mimics | Three chests, of which one or two are mimics, and skeletons |

| Creature | Hits | Behavior |
|---|---|---|
| Spider | 2 | Hangs from the ceiling, and drops to the floor when it wakes |
| Bat | 1 | Flies above the others |
| Slime | 2 | Splits into two small slimes, which take one hit each |
| Skeleton | 4 | Its shield stops shots |
| Mimic | 4 | Looks like a chest until it wakes |
| Chest | None | Opens for 200 points |

| Prize | Effect |
|---|---|
| `heart` | One more heart |
| `potion` | Heals three hearts. It is offered only when the group has lost some |
| `key` | Opens one lock of the jailer, for at most two locks |
| `scroll` | Every hit counts for one more, up to three |
| `coin` | 300 points for every player who has shot |

The creatures of the first room take about 8 hits for one player, and each room after it takes 4
more. Every further player adds half of that. A room holds at most 12 creatures. When it is full,
its creatures take more hits instead. The time between two attacks falls from 2.2 seconds in the
first room to 1.15 seconds in the fourth. These are the numbers at the normal [pace](#pace).

Barrels, crates, and pots break, in the sewer too. Each one gives 10 points and counts as a hit, so
it does not end a streak. `src/dungeon/props.rs` holds their sizes.

The goal is written at the top of the screen, because low creatures attack in front of the bottom
edge. In the room of the jailer, it is written at the bottom.

## Pace

A run follows how well the group plays, so that beginners reach the later rooms and good players
have to hurry. The group has a pace, which starts at 1.

- Each lost heart makes it 1.2 times as long, up to 1.8. When a late report shows that a shot
  stopped the attack in time, the group gets the heart and the old pace back.
- Each room that the group clears without losing a heart shortens it to 0.8 times, down to 0.7.
- The time to stop an attack and the time between attacks are multiplied by the pace. The clip of
  the jailer's attack plays faster or slower to match.
- The hits that the next room and the jailer take are divided by it.
- The hits that stop an attack of the jailer or the giant worm are divided by it when it is above 1.
  A fast pace leaves less time, so it does not ask for more hits too.

These numbers are starting values. They were chosen with simulated players that hit 50%, 70%, and 88%
of the time, and not with people. The game does not show the pace.

## Names in a file

Nodes in a kit start with the scene, for example `pipes.spawn_0` or `door.leaf_left`. Creatures have
no such start. Meshes have none either, and Blender numbers the names that repeat. Bevy names a hit
after the mesh and the material, for example `wall.001.stone` for the wall around a niche. Use the
name of the parent node to identify a piece.

Tests check that the files have the pieces and the parts that the game looks up by name, and that the
holes of the rats are where the rules put them. Run the tests after you build the models.

## Sounds

`src/dungeon/sounds.rs` computes 46 sounds on another thread when the Playground starts.
`src/sound.rs` computes the sounds of the other games while the app starts. No sound comes from a
file or another source. To listen to them, write them to a folder as WAV files:

```sh
nix develop ../..#games --command cargo run --example models -- sounds target/sounds
```

| Group | Sounds |
|---|---|
| Sewer creatures | `rat_squeak`, `rat_steps`, `roach_steps`, `roach_crunch`, `worm_rise`, `worm_attack`, `worm_sink` |
| Dungeon creatures | `spider_steps`, `spider_hiss`, `bat_chirp`, `bat_flap`, `slime_hop`, `slime_burst`, `bones_step`, `bones_fall`, `sword_swing`, `chest_open`, `mimic_wake`, `mimic_bite` |
| Jailer | `jailer_snore`, `jailer_roar`, `jailer_step`, `jailer_swing`, `jailer_slam`, `jailer_hurt`, `jailer_groan`, `jailer_fall`, `lock_break`, `lantern_out` |
| Shots | `stone_hit`, `flesh_hit`, `shield_hit`, `wood_break`, `pot_break` |
| Rooms | `door_open`, `gate_rise`, `brazier_light`, `prize` |
| Water | `ripple`, `water_hit` |
| Background, repeats | `sewer_air`, `dungeon_air` |
| Music, repeats | `music_dungeon`, `music_dungeon_drums`, `music_sewer`, `music_sewer_drums` |

- `CUES` lists the moment in a clip at which each sound starts. A test checks that every moment lies
  inside its clip. Change the cue when you change the timing of a clip.
- Every sound is mono, so that the game can place it where the creature is. The echo of the room is
  part of the sound.
- Give each copy a slightly different speed, from 0.94 to 1.06. Steps that repeat exactly sound like
  a machine.
- Keep part of every deep sound above 180 Hz. The speakers of a laptop or a projector cannot play
  what is below.

Bevy 0.20 makes a sound louder in the wrong ear when its distance times the `SpatialScale` is less
than 1. The game uses a scale of 0.3 and ears that are 12 m apart, so that everything behind the
glass is far enough away. The correct side is then about 3 dB louder, computed for a creature at the
side of a room. That tells a player left from right, but not the exact place, so keep the ring on the
screen, as [Dark scenes](./games.md#dark-scenes) asks.

## Music

`src/dungeon/music.rs` holds the notes. Each game has a calm layer, which always plays, and drums,
which join while something is awake that attacks. Both layers have 32 beats and start together, so
they stay in time. The dungeon is in D minor at 76 beats per minute, and the sewer is in E minor at
104.

- Keep the two layers of a game equally long.
- Keep the music quieter than the creatures, because players listen for them. The **Music** setting
  is a share of the volume, and starts at 50% (starting value).

## Build the models

Python scripts in `games/playground/models/` build every file. To change a model, edit its script
and build it again. Do not edit the `.glb` files.

To build all models, run this command from `games/playground` with Blender 5.1:

```sh
blender --background --python-exit-code 1 --python models/build.py
```

To build only some of them, add their names after `--`, for example `-- rat sewer`.

`creatures.py`, `boss.py`, and `rooms.py` hold the models. `flesh.py` sculpts bodies and paints
them, `shapes.py` builds hard parts and skeletons, and `surfaces.py` paints the textures that
repeat. `kinds.py` names the types that they share. Building everything takes about two minutes on
the computer in [Frame time](#frame-time).

Two builds of the same scripts make the same bytes, so a changed `.glb` always comes from a changed
script or another version of Blender. Blender returns some lists in a random order. `shapes.py` sorts
them before it moves a corner at random.

To see them in a gun light, run the viewer. Its header lists the keys and the scenes, such as
`boss`. It plays the sounds of each clip.

```sh
nix develop ../..#games --command cargo run --example models -- sewer
```

The scripts make the textures too, so none of them come from another source.

## Load the models

- Turn on the Bevy features `bevy_gltf`, `gltf_animation`, and `reflect_auto_register`. Without the
  last one, spawning a scene panics, because the game turns off the default features.
- Build the smaller copies of each texture after loading, with `src/mips.rs`. glTF files do not
  hold them, and stone sparkles in the distance without them. Then keep the textures only on the
  GPU. A second copy in main memory takes about 580 MB, measured on Linux.
- The files use `StandardMaterial` only. The ray tracer of the lagoon does not draw them.
- Colors of vertices tint shared textures. Keep them when you replace a material.

The two kits have about 68,000 triangles, the jailer has 51,000, and the other creatures have
between 8,000 and 21,000 each. All files together are 28 MB.

## Frame time

The table lists median frame times of the dungeon room without vertical sync, in a release build.
They were measured on a GeForce RTX 5070 Ti and a Ryzen 7 9800X3D while other programs also used
the GPU. The last column adds up the render passes that Bevy times on the GPU. Each value is the
higher of two runs.

| Screen | Creatures | Gun lights | Frame | GPU passes |
|---|---|---|---|---|
| 1080p | 0 | 1 | 2.2 ms | 0.8 ms |
| 1080p | 24 | 4 | 3.3 ms | 1.5 ms |
| 1080p | 48 | 4 | 3.5 ms | 1.7 ms |
| 1080p | 48 | 8 | 5.6 ms | 2.7 ms |
| 4K | 0 | 1 | 4.4 ms | 2.7 ms |
| 4K | 24 | 4 | 7.0 ms | 3.5 ms |
| 4K | 48 | 8 | 7.9 ms | 5.0 ms |

A frame at 60 Hz has 16.7 ms. Every light draws the creatures in its beam once more for its shadows,
so lights cost more than creatures. Some of the 48 creatures stand behind columns or outside the
screen. Slower graphics cards have not been measured.

Whole runs through the dungeon and the sewer at 4K, with one gun light and both last enemies, held 60
frames a second on the same computer after the first second. The render passes took 3.3 ms per frame
in the median, and 3.6 ms at most.

To measure again, give the viewer the number of creatures and lights:

```sh
nix develop ../..#games --command cargo run --release --example models -- crowd 48 8
```

The viewer opens a window of 1600 by 900. Resize it to the screen in the table. The log names the size
that it measured.

## Missing assets

- Fire and dust. A lit brazier shows glowing coals and a light, but no flames.
