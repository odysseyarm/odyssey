# Odyssey Arm style guide

One look for everything with the Odyssey Arm name on it: the website, Odyssey
Desktop, the SDK docs, firmware-facing tools, and the games. The values live in
[`tokens.css`](./tokens.css). This page says what they are for.

| Surface | Where the tokens come in |
|---|---|
| Odyssey Desktop | `crates/odyssey-desktop/src/theme.rs` mirrors the `tokens.css` values by hand as GPUI colours; update it whenever `tokens.css` changes |
| Website and docs ([odysseyarm.github.io](https://github.com/odysseyarm/odysseyarm.github.io)) | `src/styles/tokens.css` and `site.css` carry the same values; copy changes there |
| SDK diagrams (`docs/sdk/images/`) | The `--oa-dg-*` variables in the site's `docs.css` use the same palette |
| Unity games and demos | Copy the values into a USS variables file or a C# palette, see [Games](#games) |
| Bevy games (`games/`) | `games/playground/src/theme.rs` mirrors the dark values, see [Games](./games.md) |

Change a value in `tokens.css` first, then in the copies, in the same week.

## Character

Precise, calm, warm. Odyssey is hardware for aiming, and the brand borrows from
that. There is a reticle in the emblem, a dark backdrop like a range, and one hot
orange for the thing to look at. Screens stay quiet so that the target, the
camera picture or the next action stands out.

- Backgrounds are warm charcoal. Never blue-gray, never pure black.
- Orange marks the one thing to do or look at. Spread it over a whole screen and
  it stops pointing at anything.
- Rounded and soft-edged: pill buttons, 10 to 14 px corners, and thin borders where
  another design would use a heavy shadow.
- Short, plain words. Name the action ("Pair dongle"). "Pairing" names the
  concept and tells the user nothing to do. [Writing](./writing.md) has the
  full rules and the standard sentences.

## Logo

The emblem is a reticle (ochre) around a keyhole "A" (flame). The files are in
the website repository, `src/assets/images/`:

| File | Use |
|---|---|
| `emblem.png` | Emblem alone: app icons, favicons, splash screens, small spaces |
| `logo-white.png` | Emblem and white wordmark, on charcoal or photos |
| `logo-dark.png` | Emblem and dark wordmark, on light backgrounds |

- Keep clear space of at least half the emblem's width on every side.
- Never recolour, outline, rotate, stretch, or put a shadow behind it.
- Never put the emblem on orange, because the ochre ring disappears.
- Below 24 px, use the emblem alone, without the wordmark.
- In running text and UI chrome, the product is "Odyssey" and the company is
  "Odyssey Arm". Never write "ODYSSEY" or "OdysseyArm". The second form is only
  for identifiers such as `com.odysseyarm.odyssey`.

## Colour

### Brand

| Token | Value | Use |
|---|---|---|
| `--oa-brand-orange` | `#ffa44f` | The accent. Primary buttons, current item, focus |
| `--oa-brand-charcoal` | `#272525` | Dark background |
| `--oa-brand-ochre` | `#c2852c` | Emblem ring. Illustration only, never UI state |
| `--oa-brand-flame` | `#ff8344` | Emblem "A". Illustration only, never UI state |

### Roles

Use roles, never raw values. Every role has a light and a dark value, and
`tokens.css` switches them by the system setting (or `data-theme` on `<html>`).

| Role | Light | Dark | Use |
|---|---|---|---|
| `canvas` | `#faf8f7` | `#272525` | Page background |
| `surface` | `#ffffff` | `#2f2c2c` | Cards, panels, dialogs |
| `surface-alt` | `#f1eeed` | `#1f1d1d` | Sunk areas: inputs, sidebar, table headers, code |
| `surface-hover` | `#e9e5e4` | `#3a3636` | Hovered rows and ghost buttons |
| `line` | `#e5e0df` | `#45403f` | Borders and dividers |
| `line-strong` | `#cfc9c8` | `#5f5957` | Outline-button borders |
| `fg-strong` | `#111111` | `#ffffff` | Headings, key values |
| `fg` | `#2b2727` | `#e5e0df` | Body text |
| `fg-muted` | `#5f5957` | `#b5b0af` | Secondary text, captions |
| `fg-faint` | `#857f7e` | `#857f7e` | Placeholders, disabled, input edges. Not for text that must be read |
| `accent` | `#ffa44f` | `#ffa44f` | Orange fill (always with `on-accent` text) |
| `accent-strong` | `#ffb36b` | `#ffb36b` | Hovered orange fill |
| `on-accent` | `#111111` | `#111111` | Text and icons on orange |
| `accent-ink` | `#994a00` | `#ffa44f` | Orange text, links, icons, focus outline |
| `accent-soft` | `#ffe4c9` | `#3d2510` | Tint behind the current or selected item |

Text on orange is near-black. White on `#ffa44f` has a contrast ratio of 2.0:1
and fails WCAG AA. `#111111` on the same orange reaches 9.6:1.

### Status

Each status has a fill, an `-ink` for text on neutral or soft backgrounds, and
a `-soft` tint. Status colours mean something, so never use them for
decoration. Only the warning and danger fills carry text (with the colour
given). Success and info fills are for dots, shapes, and overlays.

| Status | Fill | Ink (light / dark) | Soft (light / dark) | Means |
|---|---|---|---|---|
| `success` | `#1a7f37` / `#2ea043` | `#176f30` / `#4ac26b` | `#e3f6e8` / `#16301e` | Done, connected, good result |
| `warning` | `#fbbf24` (text `#1c1917`) | `#8a5a00` / `#fbbf24` | `#fff4d6` / `#3a2e10` | Needs attention, fair result, in progress with a catch |
| `danger` | `#c4302b` (text white) | `#b42823` / `#ff7b72` | `#fde8e7` / `#3d1a19` | Failed, destructive, poor result |
| `info` | `#0b5cad` / `#6cb6ff` | `#0b5cad` / `#6cb6ff` | `#e5f1ff` / `#15263b` | Neutral hint, explanation |

Over a camera picture or a game scene, draw status in the fill colours with a
dark outline or backdrop. The soft and ink values are for UI surfaces.

### Data

| Token | Value | Use |
|---|---|---|
| `--oa-data-x` | `#ff7b72` | X axis, first series |
| `--oa-data-y` | `#4ac26b` | Y axis, second series |
| `--oa-data-z` | `#6cb6ff` | Z axis, third series |
| `--oa-player-1` to `--oa-player-4` | orange, blue, green, red | Players in a game, on dark backings only. See [Games](./games.md#players) |

### Contrast

Every text role above meets WCAG AA (4.5:1) on `canvas`, `surface`,
`surface-alt`, and `surface-hover` in both themes. The one exception is
`fg-faint`, which is for non-text use and placeholders. Check a new pair before
shipping it.

## Type

- **Inter** is the interface font. The website uses the variable font. Desktop
  bundles Inter 4.1 as static faces and loads them privately, so users do not
  need to install a font. The platform supplies fallback glyphs for characters
  Inter does not cover. Fixed-width text uses the platform monospace font.
- Headings: bold, tracking `-0.03em`, balanced wrapping, `fg-strong`.
- Body: 15 to 17 px, line height 1.5 to 1.6. Desktop UI text is 14 px with 12 px for
  captions and badges.
- Numbers that update live (battery, distances, counters) use tabular figures
  so they do not jitter, where the toolkit offers them.
- Small uppercase labels ("eyebrows") are 12 px, semibold, letter-spaced, `fg-muted`.
- Sentence case everywhere, buttons included. Write "Save zero", not
  "Save Zero".

## Shape, space and depth

| Token | Value | Use |
|---|---|---|
| `--oa-radius-sm` | 6 px | Small inner elements |
| `--oa-radius` | 10 px | Inputs, menus, small panels |
| `--oa-radius-lg` | 14 px | Cards, camera stages |
| `--oa-radius-xl` | 22 px | Hero panels, large media |
| (pill) | 999 px | Buttons, badges, status dots |

- Space in steps of 4 px. Cards pad 20 px, pages 24 to 32 px.
- Separate with a 1 px `line` border before reaching for a shadow. Cards get at
  most a small shadow, and only dialogs float.
- Dialog backdrops: black at 60%.

## Motion

Use the timings in [`tokens.css`](tokens.css). Use `--oa-ease-out` for
feedback and movement. Start feedback on input, not after a transition.

| Token | Duration | Use |
|---|---|---|
| `--oa-duration-hover` | 150 ms | Change the fill on hover. Filled buttons may lift by 1 px. |
| `--oa-duration-feedback` | 200 ms | Confirm a completed step where the person is looking. |
| `--oa-duration-movement` | 300 ms | Move an illustration between two poses. |
| `--oa-duration-pulse` | 2 s | Pulse a connecting indicator. |
| `--oa-duration-spinner` | 900 ms | Turn a spinner once while waiting for work of unknown duration. |

With reduced motion, show the final pose immediately and freeze repeating
animations. Keep the status label and measured progress visible. Reserve space
for live messages so they never move controls or take keyboard focus.

## Instructional graphics

Show the next action from the player's point of view. Draw the screen and
tracker with the same silhouettes and line weight from step to step. For the
pistol and the ATS, see [Drawing the pistol and the ATS](#drawing-the-pistol-and-the-ats). Pair the
picture with a short instruction. For a left tilt, show the top of the tracker
leaning left and label it “25° left”. Keep the label visible at the end of
the animation so the player can look away and come back.

Use the dark palette for full-screen manual calibration. Put the instructions
opposite the target. Keep the center dot and measurement lines fixed. Never
animate the black-and-white pattern the depth camera reads.

On the placement screen, use numbers for the edges printed on the back of
each marker. Show the same edge on the front view beside the off-center light.
Flip the example once and leave both views visible. When the player switches
from **Top and bottom** to **Top and sides**, keep the top guides still and
move the other three to their destinations. Keep **Freeform** visible beside
both presets so the player can adjust either layout.

The ring shows how long the tracker has stayed steady. Reset the ring on
movement or marker loss, but keep the dots for completed holds. Confirm each
hold at the target before showing the next one. A check measures error.
Only **Save** writes the result.

Check the first and last targets from across the room. Try a wrong tilt,
cover a marker halfway through a hold, and repeat with reduced motion.
The player should see what to correct without returning to the computer.

## Drawing the pistol and the ATS

A drawing should look like a small painted model: real shapes, few details,
soft light and an ink outline. The ATS is the subject and the pistol is there
to show where it goes, so the ATS is black and the pistol is light.

[`sight_offset/model.rs`](../../crates/odyssey-desktop/src/components/sight_offset/model.rs)
in Odyssey Desktop has both in 3D, in millimeters. Start from it, for flat
drawings too.

### Shapes

- **ATS:** an all-black square housing about 23 mm wide, 23 mm tall and 39 mm
  long. The front has one round opening with a small glass window, a little above
  the middle, and slants back at the bottom. Each side has four upright grooves
  with round tops. The rail clamp is on top toward the back: a block with a row of
  screws on the left, and a jaw that hooks over the rail on the right. The window
  and the grooves are what people recognize, so keep them in view.
- **Pistol:** a compact pistol of no particular make. Give it a slide with angled
  grip cuts, two rear sights and a front post, a trigger guard, and a grip with a
  panel. Leave out logos, lettering, and anything that copies one brand.
- Round or bevel every edge by 0.5 to 3 mm. A plain box or a sharp corner looks like a
  placeholder.
- Draw them at true size next to each other. If a size or a mount isn't known,
  say in the caption that it is an example.

### Colour

The object keeps its colour in both themes. Only the outline and the background
change.

| Token | Value | Use |
|---|---|---|
| `--oa-art-slide` | `#7a7270` | Slide, trigger, controls, magazine base |
| `--oa-art-frame` | `#cfc7c3` | Frame, grip, trigger guard, rail |
| `--oa-art-grip` | `#a8a09c` | Grip panel |
| `--oa-art-recess` | `#2b2828` | Sights, grip cuts, ejection port, ATS grooves |
| `--oa-art-tracker` | `#45403f` | ATS housing and clamp. Lighter than real black, so its shape shows |
| `--oa-art-screw` | `#777170` | Screws |
| `--oa-art-glass` | `#869296` | Window of the ATS |
| `--oa-art-outline` | `#2b2727` light, `#111111` dark | Outline |

Put the drawing on `surface-alt` with 10 px corners. Use no orange on the
objects. It is for the line of sight.

### Light and line

- Light comes from the upper left, in front of the object. It stays there when the
  drawing turns.
- Shade each surface softly from light to dark. Add a small highlight to the
  window. Use no cast shadow, texture or reflection.
- Outline the whole object at about 1.25 px. Use a thinner line where one part
  passes in front of another, and none for a bend within one part.

### View and measurements

- Start from the shooter's left, a little ahead and above, so the window and the
  grooves show. If the drawing turns, let people drag it, and keep the
  size steady while it turns.
- The line of sight is dashed in `accent-ink` and runs over the sights toward the
  screen. Everything else that measures is `fg-strong`.
- Draw distances in the open space in front of the muzzle, not across the pistol.
  Put the number beside its line, on the side away from the pistol.

## Components

The names below are the style guide's. The desktop builds each one in GPUI from
the colours in `crates/odyssey-desktop/src/theme.rs`, and the website's
`.button` and `.button.secondary` follow the same rules in CSS.

| Component | Name | Rules |
|---|---|---|
| Primary button | `btn btn-primary` | Orange pill, near-black label. One per view or row: the action the user came for |
| Secondary button | `btn btn-secondary` | Outline pill in `line-strong`. Everything else |
| Destructive button | `btn btn-danger` | Red fill, white label. Only to confirm something that cannot be undone (see [Undo and confirm](#undo-and-confirm)); otherwise a secondary button with `danger-ink` text |
| Ghost button | `btn btn-ghost` | No border. Toolbars and inline actions inside content |
| Sizes | `btn-sm`, `btn-lg` | Small in dense rows, large in the calibration wizard |
| Link | `link` | `accent-ink`, underlined |
| Card | `card`, `card-title` | `surface`, `line` border, 14 px corners, 20 px padding |
| Field | `field`, `field-invalid`, `label`, `help` | `surface-alt` fill, `fg-faint` edge, orange edge when focused, danger edge when invalid |
| Badge | `badge badge-{neutral,accent,success,warning,danger,info}` | Soft pill with ink text |
| Alert | `alert alert-{info,success,warning,danger}` | Icon in the status ink beside `fg` text. No fill and no border, because a tinted box with a border looks like a choice to select |
| Eyebrow | `eyebrow` | Small uppercase label above a title |
| Stage | `stage` | Black, rounded area for camera pictures and captured images in either theme |
| Progress | `progress`, `progress-fill` | `surface-alt` track, orange fill, pill ends |
| Focus | (global) | 2 px `accent-ink` outline, 2 px offset, on every focusable element. Never remove it |
| Navigation | sidebar | `surface-alt`; current page in `accent-soft` with `accent-ink` text |

The desktop app takes every colour from `theme.rs`, so a view should never
spell one out. To find colours written outside `theme.rs`, run:

```sh
cd crates/odyssey-desktop/src
grep -rnE '\b(rgba?|hsla?)\(|0x[0-9a-fA-F]{6}\b' . | grep -v '^./theme.rs'
```

A few things are left unbranded on purpose. The calibration patterns the camera
photographs are pure black and white with exact geometry. Crosshair images and
the zero target are unbranded too.

### Scrolling

A page or panel that scrolls has a thin scrollbar over its right edge. It shows while
the person scrolls or points at the edge, and for a moment when the page opens with
more below, so people can see that the page goes on. On Windows, it always shows if
the person has turned off hidden scrollbars. In the desktop app, use `scroll_area` in
`components/scroll.rs` instead of `overflow_y_scroll`.

Avoid the need to scroll where it costs nothing: put cards side by side when the window
is wide, show each thing once, and show long instructions only during the step they are
for. When there can be dozens of something, show a count that opens the list.

When a list can hold dozens, give each item one line, put the ones with a problem first,
and add a search. Let the list scroll in its own space, and open an item beside it.
Buttons for ticked items go under the list, so ticking one doesn't move the others.

### Undo and confirm

When someone selects a button, do what it says right away. Then say what changed and
offer **Undo** next to it: "Switched 3 trackers to Auto." Undo puts everything
back as it was. People learn to dismiss a question they see every time, so it doesn't
protect them. Undo does, and it doesn't slow down everyone else.

- Show the message where the change was made, not in a separate window. Keep it at
  least until the next change there or until the person leaves the page. Don't remove it on a timer.
- If part of the change failed, say which part in the same message, and still offer
  **Undo**.
- Ask first only when the change can't be undone, such as forgetting a pairing, losing
  work that isn't saved, or cutting power during an update. Say what will be lost, and
  name the action on the button: "Forget pairing", not "Yes" or "OK".
- When someone leaves a page with work that isn't saved, keep the work if you can. Say
  that it isn't saved on the page they land on, with a button that goes back to it.

### Firmware updates

An installable firmware update appears in one panel inside the device card.
Its heading shows the update status, with version details and a short
instruction below it. The Update button stays inside the panel even when long
version strings wrap.
Required updates use `warning-ink` for the heading and ordinary text colours for
the details. The device heading does not repeat the warning, and an unknown
installed version is not shown as `v0.0.0`.

## Writing

The short version is below. [Writing](./writing.md) has the rules for each
surface, the standard sentences, and their sources.

- Say what happened and what to do next: "The dongle did not answer. Unplug it
  and plug it back in."
- Use the user's words: screen, dongle, device, zero. Keep "endpoint", "PID" and
  "transport" for screens made for developers.
- Units take a space, percent does not: "3.2 m", "95%".
- No exclamation marks in errors. No blame ("You entered…").

## Games

[Games](./games.md) has the rules for sizes at a distance, input, players,
ParaLXR, and the connection screen. [Game assets](./game-assets.md) covers models,
textures, clips, and sounds. The rules below apply to every game.

Unity projects use UI Toolkit. Put the roles in one USS file and reference the
variables from every stylesheet:

```css
:root {
    --oa-canvas: #272525;
    --oa-surface: #2f2c2c;
    --oa-line: #45403f;
    --oa-fg: #e5e0df;
    --oa-fg-strong: #ffffff;
    --oa-fg-muted: #b5b0af;
    --oa-accent: #ffa44f;
    --oa-on-accent: #111111;
    --oa-success: #2ea043;
    --oa-warning: #fbbf24;
    --oa-danger: #c4302b;
}
```

- Menus default to the dark theme, since play usually happens in a dim room in
  front of a projector. A game's art direction may choose light menus, and a
  light or high-contrast option for accessibility is welcome.
- HUD text over the scene always sits on a dark backing (`canvas` at 70 to 80%
  opacity) or carries a dark outline, so it reads over any background.
- Orange is for the first player's reticle and score, and for the next action. In
  a game with several players, the others take the next `--oa-player` colours.
  Status colours keep their meaning (hit: success, miss: danger).
- Menus follow the desktop components: pill buttons, one primary per screen,
  14 px card corners.
- Use Inter through a TextMesh Pro or UI Toolkit font asset, and keep the OFL
  licence with it.
