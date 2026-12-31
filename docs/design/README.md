# Odyssey Arm style guide

One look for Odyssey Desktop, the pages it opens on a phone, the games, and the website.
[Writing](./writing.md) covers words, [Games](./games.md) covers play at a distance, and
[Game assets](./game-assets.md) covers models and sounds.

[`tokens.css`](./tokens.css) holds every value. Change it there first, then in the copies:

| Surface | Copy |
|---|---|
| Odyssey Desktop | `crates/odyssey-desktop/src/theme.rs` |
| Phone calibration page | `crates/odyssey-phone-capture/src/web/index.html` |
| Remote control page | `crates/odyssey-desktop/src/remote/remote.css` |
| Playground | `games/playground/src/theme.rs` |
| Website and docs | `src/styles/tokens.css` in [site](https://github.com/odysseyarm/site) |

## Principles

- **Show the next step.** Someone who opens a page should see what to do before they read
  anything.
- **Show the device.** People recognize a tracker by its shape sooner than by its name.
- **Keep the page quiet.** The room is often dark and the person is looking at a target.
- **Show what's true now.** Leave out controls that can't do anything yet, and say what's
  missing instead.
- **Keep everything in its place.** Only the person moves things on a page. See
  [Things that change by themselves](#things-that-change-by-themselves).

## Color

Desktop, the phone pages, and the games are always dark. The website also has a light theme,
with its values in `tokens.css`.

**Use a role, never a raw value.** A role says what the color is for, so a change reaches every
place at once.

| Role | Value | Use |
|---|---|---|
| `surface-alt` | `#0b0a0a` | Menu, and areas sunk into a tile |
| `canvas` | `#121111` | Page |
| `surface` | `#1e1c1b` | Tile, dialog, sheet |
| `surface-hover`, `line` | `#2a2726` | Tile or row under the pointer, line between rows |
| `control` | `#353130` | Button, chosen option |
| `control-hover` | `#423d3b` | Button under the pointer, badge |
| `line-strong` | `#5f5957` | Edge of something that isn't filled |
| `fg-strong` | `#ffffff` | Titles, labels, values |
| `fg` | `#e5e0df` | Text |
| `fg-muted` | `#b5b0af` | Descriptions, captions |
| `fg-faint` | `#857f7e` | Placeholders and field edges. Never text that has to be read |
| `accent` | `#ffa44f` | The next step, the current page, the chosen tile |
| `accent-strong` | `#ffb36b` | Orange under the pointer |
| `on-accent` | `#111111` | Text on orange |

- **Raise things with a lighter surface.** Page, tile, control: each is one step brighter. Don't
  add borders or shadows. Only dialogs and sheets float.
- **Keep orange for the next step.** It can't point at five things at once.
- **Put near-black text on orange.** White on orange is unreadable (2.0:1).
- **Keep text at 4.5:1 or more** on the surface behind it. Every text role above reaches it on
  every surface, except `fg-faint`.

### Status

| Status | Color | Means |
|---|---|---|
| `success-ink` | `#4ac26b` | Connected, done, good |
| `warning-ink` | `#fbbf24` | Needs someone to act |
| `danger-ink` | `#ff7b72` | Failed, or will be lost |
| `info-ink` | `#6cb6ff` | Good to know |

- **Put a word with every status color.** Some people can't tell the colors apart.
- **Never decorate with a status color.**
- **Give data its own colors.** `--oa-data-x`, `-y`, and `-z` are for axes and charts, and
  `--oa-player-1` to `-4` for [players](./games.md#players).

## Type

Inter, in sentence case. Desktop and the Playground bundle it.

| Size | Weight | Use |
|---|---|---|
| 34 px | Bold | The next step on Home |
| 26 px | Bold | Page title |
| 18 px | Bold | Tile title |
| 16 px | Regular | Text in calibration, label of a large button |
| 14 px | Regular, semibold for labels | Everything else |
| 12 px | Medium | Badges, menu labels, captions |

- **Make a title bigger or bolder, not another color.**
- **Use tabular figures for numbers that change,** so they don't jitter.

## Space and shape

Use 2, 4, 8, 12, 16, 20, 24, 28, 40, or 60 px. Small steps go inside a component and large ones
between components.

| Element | Size |
|---|---|
| Page | 24 px above and below, 28 px at the sides, at most 1280 px wide |
| Tile | 20 px padding, 12 px corners, 20 px to the next one |
| Row | At least 60 px high, 20 px at the sides |
| Button | 40 px high, 8 px corners. Large is 52 px, small is 32 px with 6 px corners |
| Menu | 80 px wide, 60 px for each page |

- **Group with space first,** then with a tile, then with a line.
- **Don't put a tile in a tile.** Sink the inner part with `canvas` instead.
- **Keep targets large.** On a phone, make everything that can be tapped at least 44 px high.

## Layout

- **Give each page one job,** named by its title: Home, Screens, Devices, Games, Settings.
- **Put a feature on the page of the thing it changes.** Other pages link there.
- **Put what's done every day within one click.** Zeroing is a button on Home, with the display
  beside it. Setting something up once can take more steps.
- **Open details beside the list,** in a sheet, so that the list keeps its place.
- **Avoid scrolling to the next step.** Put tiles side by side when the window is wide.
- **Let text wrap.** It never goes past its tile or under a button. When both don't fit side by
  side, the button goes under the text. In Desktop, start a piece with text from `fitting`
  (`components/ui.rs`).
- **Keep long lists short.** Give each item one line, put problems first, and add a search. Buttons
  for ticked items go under the list, so that ticking one doesn't move the others.
- **Use `scroll_area`** (`components/scroll.rs`) for whatever scrolls in Desktop. Its scrollbar shows
  that there is more.

### Things that change by themselves

A tracker loses the screen, a device connects, a command finishes. The person did none of that, and
may be aiming or about to press a button, so nothing on the page may move because of it.

- **Give a live message its own space,** as large as its longest text. In Desktop, `steady`
  (`components/ui.rs`) does that. Keep the texts short, so that the space stays small.
- **Keep buttons where they are.** On a page with live data, disable what can't be used right now
  instead of removing it, and keep its label.
- **Change the color, the icon or the words,** not the size or the order.
- **Keep a device's place in a list** while it is away.
- **Put text of unknown length last,** such as an error from the system, where nothing is below it.
- **Moving things is fine when the person asked for it,** by opening a section or choosing another
  tracker.

## Components

Desktop builds these in `components/ui.rs`.

### Buttons

| Kind | Look | Use |
|---|---|---|
| Primary | Orange | The next step. One in a tile, and rarely two on a page |
| Secondary | `control` | Every other action |
| Ghost | Text only | Small actions beside something else |
| Danger | Red | Confirming what can't be undone |

- **Start the label with a verb and name the result:** "Zero tracker", "Save zero".
- **Tell choices apart by color, not size.** Buttons next to each other have the same height.
- **Never make a destructive action primary.**
- **Show hover, press, focus, and disabled.** Focus is a 2 px orange ring, 2 px away from the button.
- **Name an icon-only button** for screen readers, and show the name on hover.

### Choices and settings

| Control | Use |
|---|---|
| Switch | On or off, applied at once, in a settings row |
| Checkbox | On or off in a narrow panel, a form or a list. Its label is right beside it and ticks it too |
| Segmented control | Two to four short options that all fit |
| Dropdown | More options, or long ones |
| Picture tiles | A choice that is easier to see than to read, such as a display |
| Slider | A value people find by trying. Show it beside the slider |
| Number field | A value people know or measure |

- **Put settings in rows:** the name and one line about it at the left, the control at the right.
- **Fill the chosen option with `control`.** A chosen tile gets an orange edge too.
- **Keep fields filled, with a thin edge.** The edge is orange with focus and red with a mistake, and
  the message under it says how to fix it.

### Messages

- **Show an icon beside the text, without a box.** A tinted box looks like something to select.
- **Show it where the problem is.** The menu marks the page, and the page marks the device.
- **Give one step that fixes it,** as a button if Odyssey can do it.
- **Reserve space for live messages.** See
  [Things that change by themselves](#things-that-change-by-themselves).
- **Use badges for short facts,** such as "Recommended". They are gray, because they aren't news.

### Icons

- **Use one line weight and one meaning per icon.** Bluetooth has its own symbol. Arcs mean Wi-Fi.
- **Put a word beside an icon** unless everyone knows it, such as a cross that closes.

## Undo and confirm

- **Act right away, then offer Undo.** "Switched 3 trackers to Auto." with **Undo** beside it. People
  dismiss a question they see every time.
- **Keep the message** where the change was made until the next change there or until the person
  leaves. Don't remove it on a timer.
- **Say which part failed** in the same message, and still offer **Undo**.
- **Ask first only when it can't be undone.** Say what will be lost, and name the action on the
  button: "Forget pairing", not "OK".
- **Keep unsaved work** when someone leaves the page. Say so where they land, with a way back.

## Motion

| Token | Time | Use |
|---|---|---|
| `--oa-duration-hover` | 150 ms | Color under the pointer |
| `--oa-duration-feedback` | 200 ms | A step that finished |
| `--oa-duration-movement` | 300 ms | Something that moves or opens |
| `--oa-duration-pulse` | 2 s | Waiting for a device |
| `--oa-duration-spinner` | 900 ms | One turn of a spinner |

- **Answer input at once.** Motion explains a change, and never delays it.
- **Use `--oa-ease-out`** for whatever moves.
- **Respect reduced motion.** Show the end of the movement and keep the words.

## Pictures

### Devices

Desktop draws the tracker, dongle, and marker board from the 3D models in
`components/art/devices.rs`. Use those models for new pictures too.

- **Set the device straight on the tile,** without a box or a cast shadow. A soft light from behind
  separates the dark housing from the dark tile.
- **Light it from the upper left,** also while it turns.
- **Keep its real colors** (`--oa-art-*`). Orange is for lights and lines of sight.
- **Dim a device that is off or away.** Don't hide it.
- **Show what people recognize:** on the ATS, the round window and the grooves on its sides.
- **Draw a pistol of no particular make,** lighter than the ATS, without logos or lettering.

### Instructions

- **Draw what the person sees from where they stand,** with one short sentence.
- **Keep the same shapes and line weight** from step to step.
- **Dash the line of sight in orange.** Other measurements are white, with the number beside the line.
- **Draw to scale.** If a size or mount is unknown, call the picture an example.

### Targets and patterns

- **Leave color out of a target.** The zero target is light paper with gray rings and a dark center:
  iron sights stand out on the paper, and a red dot on the center. The aim is the only orange on it.
- **Never restyle or animate a calibration pattern.** The camera needs its exact black and white.

## Logo

The files are in `src/assets/images/` of the website repository: `emblem.png`, `logo-white.png` for
dark backgrounds, and `logo-dark.png` for light ones.

- **Leave half the emblem's width free** on every side.
- **Never recolor, outline, turn, or stretch it,** and never put it on orange.
- **Use the emblem alone** below 24 px.
- **Write "Odyssey"** for the product and "Odyssey Arm" for the company.
- **Keep ochre and flame** (`--oa-brand-ochre`, `--oa-brand-flame`) for the emblem and illustrations.

## Checks

A view in Desktop never spells out a color. This finds the ones that do:

```sh
cd crates/odyssey-desktop/src
grep -rnE '\b(rgba?|hsla?)\(|0x[0-9a-fA-F]{6}\b' . | grep -v '^./theme.rs'
```

Look at each page you change in a window of 1100 × 760 px, with nothing connected, one tracker, and
many. Then unplug a tracker and turn it away from the screen: nothing may move.
