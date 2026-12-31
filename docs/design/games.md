# Games

These rules cover the games and demos that people play with an Odyssey tracker.
They extend the [style guide](./README.md) and [Writing](./writing.md), which
still apply. The first game that follows them is
[`games/playground`](../../games/playground/README.md).
[Game assets](./game-assets.md) covers models, textures, clips, and sounds.

Values marked "starting value" come from the first game and have not been tested
with players at a real screen.

## Distance

Players stand back from the screen, often several meters, and the screen can be a
monitor or a projected wall. Size everything by the height of the screen, never in
pixels.

| Element | Height, as a share of the screen (starting values) |
|---|---|
| Caption | 2.4% |
| Body text and button labels | 3% |
| Screen title | 7% |
| Game title | 14% |
| Button | 9% |
| Stepper button | 7% |

Give each player a crosshair with a dark ring behind the color, so that it reads
over bright and dark scenes.

## Look

- Games are dark, because play usually happens in a dim room. Use the color roles of the
  [style guide](./README.md#color). In Unity, put them in one USS file.
- Put text over the scene on `canvas` at 80% opacity, or give it a dark outline, so that it
  reads over any background.
- Keep one primary button on each screen of the menu.
- Status colors keep their meaning: `success` for a hit, `danger` for a miss.

## Input

- Every button accepts a shot, a click, and the keyboard. A player never has to
  walk to the computer to use a menu.
- When an app holds several games, show each one as a large card with its name, what
  to do, and how long it lasts. Make the whole card the button.
- A shot counts at the moment the trigger broke, as
  [Scoring shots](../sdk/shots.md) describes. Do not score the latest aim.
- Take no shots from trackers in the first 0.7 seconds of a page or a game (starting value).
  Players still fire at what was there before, and would press a button that they have not
  read. The mouse and the keyboard work at once.
- When the time of a game is up, say so for 2 seconds before the results (starting value). Count
  the shots that were fired in time and reported late.
- The mouse always works menus. During play, it is a player only when a setting,
  off by default, says so. It never takes the place of a tracker that can't play.
- When nobody can play, say why and what to do, on the page where players choose a
  game and over a running game.
- Stop the clock of a game while nobody can play it, so that an empty battery does not cost a
  run. Say that the game waits. After 120 seconds (starting value), leave it as Escape does.
- The mouse never shares a score with a tracker.
- Say on the screen during a game which key leaves it. Do not make it a button, because a stray
  shot would hit it.

## Players

- Do not limit the number of players. Lay out scores so that they wrap.
- Count a tracker as a player from its first aim at the screen until 60 seconds after its last
  (starting value). A tracker that lies on a table or charges is connected too, and nobody should
  wait for it. A player who only lowers the ATS stays a player.
- Keep points, streak, and accuracy per player. One player's miss never affects
  another player.
- When players share targets, let a shot score a target that another player hit up to 0.3 seconds
  before. That is how late a report can be, and nobody can see a hit that soon. Count a target once
  for each player.
- Show more shared targets to a group, so that nobody has to wait for one. Skim shows (n + 1) / 2
  times as many for n players, but at most 3 times (starting values).
- Take player colors from `--oa-player-1` to `--oa-player-4`, in the order the
  trackers connect. A mouse that plays next to trackers is white. Show the player's
  name wherever color identifies them, because colors repeat after four players.
- When several people play, number them in the order they join. Show the number beside the score and
  on the crosshair. Nobody's number or place in the list changes during a game.
- A tracker that disconnects during a round keeps its score, its number, and its place.
- When players can get in each other's way, give each one their own target and put
  their name, score, and remaining shots under it.
- If players must share a target, say so on its label and list everyone with their own
  score. Put each player's number on their crosshair and on the marks of their shots.
- A shot at another player's target costs nothing. Point the player to their own.
- Size precision targets by the angle they cover from where the farthest player
  stands, using the width of the calibrated screen. Make each scoring ring at least
  4 MOA wide (tentative), and aim for 8 MOA (starting value).
- Lay out the targets again when a player joins before the first shot of a round. After it, keep
  the layout, even when a player steps back or joins.

## ParaLXR

ParaLXR makes the screen look like a pane of glass. The scene shifts as the player
moves the ATS, so a player leans with the ATS to look around an object.

- ParaLXR follows the ATS, not the player's head. Write "Lean with your ATS", and
  never ask the player to move only their head.
- While a player aims, their eye is on the sight line, behind the gun. Take the
  line from [`aim_pose`](../sdk/coordinate-systems.md#aim-pose) and draw the scene for
  that point. Put the eye 60 cm behind the sights by default (starting value), and let
  the player adjust the distance. At the sights themselves, the view would swing
  whenever the player turns the ATS to aim elsewhere.
- Keep the view at rest while the measured point stays within 4 cm per meter to the
  screen (starting value, tuned on synthetic marker noise). Tracking noise moves that
  point far more than it moves the aimpoint, and following it shakes the scene.
- Average the measured point before you compare it with that distance, which is the
  slack. Use an exponential average with a time constant of 0.14 s (starting value).
  Compare the view with the average, never with a single report.
- Start to glide when the average is farther from the view than the slack. Continue
  until the average is within 20% of the slack (starting value). A view that stops at
  the edge of the slack soon has to start again.
- Glide with a critically damped spring, so that the view starts and stops without a
  jerk. Use an angular frequency of 8 rad/s, which makes a glide of about a quarter of
  a second (starting value). Step the average and the spring with their exponential
  solutions, so that the motion does not depend on the frame rate. With `dt` as the
  frame time in seconds, run the first line in every frame and the rest while the view
  glides:

  ```text
  average += (report - average) * (1 - exp(-7 * dt))
  offset = view - average
  push = (velocity + 8 * offset) * dt
  view = average + (offset + push) * exp(-8 * dt)
  velocity = (velocity - 8 * push) * exp(-8 * dt)
  ```

  Set the velocity to zero while the view rests.
- The price of a steady view is delay. Following a lean takes about 0.8 s instead of
  0.4 s, measured on synthetic noise as the time to cover 80% of a 25 cm lean at 2 m.
- Build the projection from the view point through the four corners of the calibrated
  screen. The camera always faces straight at the glass. Turning it toward the
  player's aim breaks the effect.
- A point on the glass must stay at the same pixel wherever the ATS is. Test this.
- The view can match only one ATS. Hold it still when two or more people play, and
  leave out targets that need a player to lean.
- Offer a strength setting that goes down to off.
- Hold the view still in a precision game too, so that the target does not drift.
- Limit how far the view travels, so that the player never sees the edge of the
  scene, and never loses a target or an attacker behind the edge of the screen. Check
  the limit for a narrow and a wide window.
- Move the view only while the aimpoint is on the screen or within half a screen of
  its edge. Tracking can continue for seconds after a player lowers the gun, and the
  point behind a lowered gun is not their eye. Hold the view still until they aim
  again, and return it to the center after 5 seconds (starting value).

## Ranges

- Give targets their real size and distance in meters. Draw them from the player's eye by
  default, so that a target covers the same angle as a real one.
- Keep the lanes flat and the backstop plain, so that a player finds the target and their
  hits at once.
- Attach a hole to the target it hit, in the color of the tracker that fired.
- Delay a zero that starts with a shot by 3 seconds (starting value), so that the player
  has time to aim at the center again.
- Let the player hide every control, and keep one small button that brings them back.

## Moving targets

- When a real target would move while the shot is on its way, simulate that time, so that the
  player has to lead the target. After a miss, show the lead that the shot needed and the lead
  that the player gave.
- Score a shot at the place where the target was when the trigger broke. The report of a shot
  arrives later, and the target has moved since.
- Show where a target will come from for 2 seconds (starting value) before it moves.
- Keep a target in view for at least 0.9 seconds (starting value) on every screen size. Lay
  out its path from the edges of the screen, not in meters.
- Draw a short trail behind a small, fast target, so that the player sees its direction.

## Screens

A computer can have several calibrated screens, and each screen can run its own game. A
game plays on one screen.

- Choose the screen in this order: the `--odyssey-screen <id>` argument, the only
  calibrated screen, and then the player's answer to "Which screen is this game on?".
  Label the ids 0 to 5 "Screen 1" to "Screen 6", as Odyssey Desktop does. Never choose
  from the first aim.
- Take the answer from the mouse or the keyboard. Do not take it from a shot, because no
  aim can be trusted before the choice.
- Remember the answer, let the player change it, and use it only while that screen is
  calibrated. The argument wins over the answer and is not saved.
- Stay on the screen in play while it is calibrated, so that a calibration that appears
  does not interrupt a round. Ask again only when that screen loses its calibration and
  several others remain.
- When the argument names a screen without a calibration, say that this screen is not
  calibrated and keep checking. Do not use another screen instead.
- Treat a tracker that aims at another screen as not aimed at this one: no crosshair, no
  hit, no menu press, and no effect on the view. Judge a shot by the tracking at the
  moment it was fired. After 5 seconds (starting value), stop counting that tracker as a
  player of this game.
- Keep running, drawing, and accepting shots while the window has no focus.
- Open on the monitor that the `--odyssey-display <name>` argument names.
- Save shared settings by renaming a complete file over the old one, so that a second
  copy never reads half a file.

## Connection

- The game starts, and can be played, without Odyssey Desktop. It connects by
  itself and keeps trying.
- Draw the path the data takes: tracker, Odyssey Desktop, game. Move dots along a
  link only while real tracking data arrives.
- Show each connected tracker in the scene, turned the way the real one is. The
  player can then tell which tracker is which.
- Name one problem at a time and one step that fixes it, starting with the problem
  nearest to the game.
- Pair every status color with a word.

## Scene

- Aim for simple shapes, rich materials, and strong light. Do not imitate a
  photograph.
- Put the sun on the player's side of the scene, so that the faces they see are lit.
- Make menu panels and menu buttons almost solid, at 96% opacity. Labels shown
  during play stay at 80%, so that they hide less of the scene.
- What a player sees is what a shot hits. A shot follows the same reflection and
  refraction as the picture.
- Cover a place until the graphics card can draw all of it, and hold the clock of the game until
  then. Otherwise parts of the scene are missing or black at first. Say that the game is loading
  when this takes longer than half a second (starting value).
- Ray tracing is an improvement and never a requirement. Leave out targets that can
  be found only in a ray-traced reflection when it is off.
- Fly a tracer in from the player's side of the glass. Start it at the gun, from the
  shot's `aim_pose`, but below the sight line and far enough back to be outside the
  view. Curve it onto the line that scored, so that it passes the glass at the aimpoint
  without a kink and follows the exact path beyond it. The player sees it cross the
  edge of the screen and shrink into the crosshair. For a mouse, or before
  calibration, start it below the view.
- Give a tracer a thin, white-hot core inside a wider streak in the player's color. Keep
  the streak dim enough that its color does not wash out.
- Exaggerate the angle of a shot. The more a player shoots across the screen, the
  farther to their side the tracer starts, so a shot from the left sweeps in from the
  left. A straight shot comes from below.
- Keep orange for the first player and the next action. Do not give targets the
  exact accent color.

## Graphics settings

- Offer one quality for everything, and every part of it as a setting of its own. Name them as
  other games do. When a part is changed, call the quality "Custom".
- Choose the first quality by the kind of graphics card. A player on a slow computer should not
  have to find the settings before the game runs smoothly.
- Limit the resolution of the scene in lines, and not as a share of the display's. A slow computer
  on a 4K television then draws no more than on a small monitor.
- Draw texts, buttons, and crosshairs with every pixel of the display in every quality.
- Never let a lower quality hide what a player must see or shoot. Compare every place in every
  quality, and the dark ones first.
- Work out what doesn't change once, such as the light of a sky, and not in every frame.
- Measure the time of each part on a graphics card, and the time of a frame on a slow one. A fast
  card hides what costs a slow one the most.

## Dark scenes

A dark scene shows off the gun light: the place a player aims at is the place they see.

- Give each tracker its own gun light, and point it at the aimpoint. A beam 24° wide with a bright
  center of 8° (starting value) lights about 2.5 m at a distance of 6 m.
- Start the light beside the eye, 0.1 m to the right and 0.15 m down, so that every object throws a
  shadow that the player can see. A light at the eye hides its own shadows.
- Keep beams white. Player colors stay on crosshairs, tracers, and scores, because a colored beam
  would change the colors of the scene.
- Keep a trace of light everywhere, so that a player sees large shapes at the edge of the beam. A
  brightness of 8 cd/m² (starting value) is about a third of the indoor range at night. Never let a
  screen turn fully black. It looks like a fault.
- Warn before anything attacks from the dark. Show eyes, a shadow, or a ripple, and play a sound.
  The player needs time to turn the beam. Start with 1.5 seconds.
- Let the player see where a threat comes from without sound too. Keep its mark on the screen, at
  the edge on that side when the threat is outside.
- Light menus and scores on their own. They never depend on a beam.
- Do not flash the whole screen. Between two shots, a muzzle flash lights only what is near.
- When several people play, let their beams overlap. Two beams on one target are a reason to
  play together.

## Difficulty

- Let a game follow how well its players do, so that beginners see most of it and good players stay
  challenged. Change the time to react before the number of enemies, because it matters most to
  beginners.
- Change it in small steps, and never during an attack that the player has already been warned of.

## Movement through a place

- Hold the scene still while the player shoots. The screen is a pane of glass, and a scene that
  moves behind it works against ParaLXR.
- Between fights, move the scene straight toward the player. Do not turn it or tilt it. With
  reduced motion, fade to the next place.
- Let the player choose a way by shooting a door or a sign. Give each way the size of a button.
- Choose for the group after 30 seconds without a shot (starting value), so that a run does not
  wait forever for players who are there but do not shoot.
- A run ends within 10 minutes (starting value), because the player stands and holds a gun.
- Build random rooms from a seed, as in [Tests](#tests), so that a run can be repeated.

## Motion and sound

- With reduced motion, the scene calms its waves, targets appear at full size, and
  score labels stay in place.
- Answer every shot with light and sound in the same frame, hits and misses alike.
- Never convey something by sound alone.

## Tests

- Keep the rules of a game apart from drawing, and give them a clock and a random
  seed. Record a round as text with an expect test.
- Try each screen with the simulator, once with one tracker and once with several.
