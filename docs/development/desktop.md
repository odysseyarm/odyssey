# Desktop development

Odyssey Desktop combines the GPUI application with the local hub client and device workflows. Simulator and GUI checks say nothing about physical devices, so don't cite them as hardware test results.

## Code locations

- `crates/odyssey-desktop/src/` contains the application, views, and simulator control client.
- [GUI smoke tests](../../crates/odyssey-desktop/tests/gui_smoke.rs) exercise real application widgets through semantic automation.
- [Offline Desktop](../../crates/odyssey-desktop/OFFLINE.md) documents offline policy, firmware packs, and network behavior.
- [Tracking regression tests](../tools/tracking-regression.md) are covered in the tool guides.

## Remote control

Remote control lets a browser on a phone or laptop select a display and tracker and start calibration or Zero. Those workflows finish on the TV. The browser uses Dioxus pages served by Desktop, not the local hub socket, so it needs no SDK update and no internet connection.

To connect a browser:

1. On the TV, select **Settings** > **Remote control**, then choose a trusted private network. Desktop listens on that network's IPv4 address, on TCP port 8765, until you turn off remote control or quit.
2. In a browser on the same network, scan the QR code or enter the HTTPS address.
3. Desktop generates a self-signed certificate for each address. Before you accept the browser's certificate warning, check that its SHA-256 fingerprint matches the one on the TV.
4. Enter the pairing code shown on the TV. The code is valid for two minutes.
5. Approve the request on the TV.

Desktop remembers approved browsers. To remove a browser's access, revoke it in **Settings** > **Remote control**.

To use your own certificate, for example when the browser can't show the fingerprint or your network requires a trusted certificate, set `ODYSSEY_REMOTE_CERT` and `ODYSSEY_REMOTE_KEY` to PEM file paths before you start Desktop. The certificate must cover the selected IP address. Don't share the generated PEM file, because it contains the private key.

## Pages

The sidebar has one page for each thing people come to do:

- **Setup** chooses the display and tracker, then checks aim with Zero tracker. It shows a group switch when more than one group has screens. With more than five trackers, the list gets a search and scrolls in its own space, and the chosen tracker stays above it. The list in Zero tracker works the same way (`views/zero/tracker_choice.rs`), so its controls stay on the screen.
- **Screens** holds screen groups with the exposure their trackers share, and every calibrated screen with its calibration history.
- **Devices** holds connected trackers with everything set for each one, including a group of its own and where its exposure comes from, then dongles and this computer's Bluetooth. Each one shows its own firmware, updates, pairings and settings. **Pair tracker** opens the pairing steps at the top of the page.
- **Accessories** holds marker boards, which belong to a screen, and shot sensors, which belong to a tracker.
- **Settings** holds everything about the app itself, and USB diagnostics for a device that doesn't show up on its own page.

Calibration and Zero tracker open from Setup and have no sidebar entry. Manual calibration asks its questions in the same order as automatic calibration, with the same words and pickers. Zero tracker keeps zeroing, saving, undoing and removing together. The sight offset and shot delay are set once for a mount, so they come last. Put a new feature on the page for the thing it changes, and have other pages link to it instead of repeating its controls.

## The list of trackers

**Devices** has to work with dozens of trackers, so a tracker takes one line: its name, group, exposure, battery and connection. Trackers with a problem come first and say what it is. The rest are in order of name, so a line stays in place when a tracker reconnects. With more than five trackers there is a search, and a button for each group and for the trackers with a problem.

Selecting a line opens that tracker's settings beside the list, or above it in a narrow window. A tracker that is the only one opens by itself. Ticking lines shows buttons under the list that change the group or the exposure of all of them. Those changes apply right away and leave a message with **Undo**, which puts each tracker back to what it had. A tracker that already has the chosen group or exposure is left alone, unless its group failed to apply. `views/devices/entry.rs` decides what a line says and the order, and `views/devices/changes.rs` makes the changes.

A dongle or Bluetooth connection shows one line with what it carries, plus anything to act on. **Details** has its trackers, firmware version, pairing buttons and limits.

## Screen groups

A screen group has a name, one marker power, one exposure and gain, and the calibrated screens played on together. Every tracker shares the same groups, and one group is in use for all of them. A tracker can be set to always use one group, which the hub saves with the tracker. That can be the group everyone uses now. The tracker then stays on it when everyone switches, and its settings say so. A tracker tracks only the screens in its group, with one exposure and gain, so aiming at another screen in the group doesn't change its camera settings.

Arrange the markers differently on each screen in a group, so that the tracker can tell the screens apart. [Placement for several screens](../../crates/odyssey-autocalib/MARKERS.md#placement-for-several-screens) has the rules.

When calibrating a screen, select the power your markers use: **Low power** with two wires connected, or **High power** with the third wire connected too. Use these names everywhere, and leave the wiring to the question mark beside the choice. Desk and TV setups start with low power selected; projectors start with high power selected. These are suggestions, not wiring detection.

The hub keeps groups and calibrations consistent:

- A calibration made without a group choice joins the first group with its marker power. If there is none, the hub adds **Low power** or **High power**.
- Recalibrating with another marker power moves the screen out of groups that no longer match.
- A screen removed from every group stays out until someone adds it to one, and trackers don't follow it.
- Marker power is fixed once a group exists. The last group can't be removed.
- Removing a group moves each tracker that used it to the first group that has a screen.

The **Screens** page is about the room. Group cards come first, side by side when the window is wide. A card says whether the group is in use, how many connected trackers use it, and how many of those have their own exposure. **In use** marks the group everyone uses, and **In use by 2 trackers** a group that only trackers with their own group use, because several groups can be in use at once. **Show on Devices** opens **Devices** with only those trackers, or the tracker's settings when there is only one. The card doesn't list them, because there can be dozens. A second line counts the trackers that always use the group, connected or not, and **Same as everyone** releases them. Each calibrated screen shows once with its calibration history: in the first group that has it, or under **Unused screens**, which isn't a warning because a screen can stay calibrated without being used. **Add to group** there, and **Move to** in a group, list the groups with that screen's marker power that don't have it (`views/screens/place.rs`). Both call the hub's `PlaceScreen`, which changes only the group the screen leaves and the one it goes to. Another group that has the same screen only names it. Trackers that follow no group, or whose group can't be read, get a warning at the top.

Manual and automatic calibration share the group choice in `views/calibrate/group_choice.rs`. It starts on the group that has the screen (the one the chosen tracker follows, if that has it), then the tracker's group, then the first with that marker power. When none fits and nobody names one, the hub adds **Low power** or **High power** itself. The groups change only after the calibration is saved, so leaving or a failed save adds no group. If only the group change fails, the calibration stays saved and the page says so.

In a tracker's settings on **Devices**, **Exposure from** picks what sets its exposure and gain. **Same as** the group is the default. **Only this tracker** gives it a pair of its own, and **Auto**, which is experimental, lets the tracker adjust them. The choice applies and is saved at once. The fields always show the values in use, and they are read-only for **Auto**. Their save button names who gets them: **Save for** the group changes every tracker that uses the group's exposure, and **Save for this tracker** changes one. **Save tracker settings** leaves them out. **Setup** marks every tracker that has its own group, has its own exposure or uses auto exposure with a badge, because someone has to know it is different. **Screens** counts them. Older firmware offers only what it supports.

A tracker holds one exposure and gain at a time, so applying a group's replaces its own. The hub keeps the tracker's own pair in `named_screen_groups` meanwhile. It answers for that pair when the tracker's settings read or write it, puts it back when the tracker leaves the group's exposure, and swaps it in while the tracker saves its settings to flash.

**Use group** on a card, or a group in Setup, switches every tracker that isn't set to always use another one. **Edit exposure** sets the group's exposure and gain without a tracker, and applying it turns off auto exposure. Trackers that aren't connected follow when they connect. To check the screens, select **Check screens**, and from where you play, aim at each screen until it shows **Markers detected**. The steps show only after you select it. This confirms the tracker saw all six calibration markers there; repeat the check when the lighting or your position changes.

Applying a group's exposure requires firmware that supports fixed exposure presets. Other trackers can switch groups, but keep one exposure, so use the same marker power on every screen you want to track with them.

The groups are saved in the hub's UI state as `named_screen_groups`. The older `screen_groups` entry, which had one group per marker power, is read once and converted.

## Undo

The style guide's [Undo and confirm](../design/README.md#undo-and-confirm) section says when to offer **Undo** and when to ask first. What each **Undo** needs is kept until the next change of the same kind:

- **Removed screen group:** the hub keeps the last one with the trackers that used it (`ScreenGroupStore::undo_remove`). A tracker that was given another group since stays there.
- **Restored calibration:** `session::restore` returns the calibration and the history entries it replaced, and `session::undo_restore` writes them back.
- **Replaced calibration:** automatic calibration adds the old one to the history before it saves. **Undo** restores it, puts back which screen each display had and which groups had the screen, and returns to the result, which isn't saved any more.
- **Zero:** the hub keeps the zero that the last reset or removal replaced until the tracker is zeroed again (`UndoZeroChange`).

Closing Zero tracker keeps every tracker's state in memory, so opening it again continues where it was. Setup shows a zero that isn't saved.

## Simulator checks

Simulator support requires the `sim` feature at build time and `--sim` or `ODYSSEY_SIM=1` at runtime. The `--no-discovery` option leaves physical devices, dongles, and Bluetooth discovery untouched. GUI automation uses simulator mode with discovery disabled, isolated temporary configuration, and private runtime directories.

To compile and lint the simulator code, run these commands from the repository root:

```sh
cargo check --locked --offline -p odyssey-vision-tool --features sim --all-targets
cargo clippy --locked --offline -p odyssey-desktop --features sim --bin odyssey-sim-control --tests
```

The simulator-control binary connects to a running hub that has the simulator enabled; it does not start a simulator of its own. The snapshot and scenario commands are defined in its usage text in `crates/odyssey-desktop/src/bin/odyssey-sim-control.rs`.

## GUI smoke test

The ignored native GUI smoke test starts its own desktop process with `--sim --no-discovery --temp-config calibrate --demo --diagonal 55`. It needs a native display, and no other Odyssey hub can be running. The test drives real text inputs, dialogs, and sidebar navigation, and checks widget semantics rather than screen coordinates.

Run it with `cargo nextest` from the repository root:

```sh
cargo nextest run --offline --locked -p odyssey-desktop \
  --features ui-automation,sim --test gui_smoke --profile gui --run-ignored only
```

To simulate a 4K TV at 300% scaling on Linux:

1. Start a private X11 display with Xvfb at `3840x2160x24` and `-noreset`.
2. Point `DISPLAY` at that server, and unset `WAYLAND_DISPLAY`.
3. Run `printf 'Xft.dpi: 288\n' | xrdb -merge`.
4. Start the test.

Setup should show a 1280 × 720 display. The test checks that the entire Zero tracker button fits in the Setup viewport without scrolling.

The test writes evidence to `target/gui-smoke/<PID-nonce>/` by default. Set `ODYSSEY_GUI_ARTIFACTS` to choose another artifact root, or `ODYSSEY_GUI_EXECUTABLE` to run a separately packaged instrumented app. Evidence includes screenshots, widget snapshots, and logs. When the test fails, it tries to write `failure.png` and `failure.json`. Screenshots are for manual review, not pixel baselines.

The Windows release workflow runs hosted MSI install/uninstall checks and waits for a separate isolated GUI result. The GUI package and runner exercise simulator scenarios; these checks do not test USB, Bluetooth, or DFU. Testing physical hardware requires separately enrolled devices and exclusive device leases. See the [desktop release workflow](../../.github/workflows/desktop-release.yml).

## Calibration regression

The headless save regression test uses simulator storage. It covers replacing a screen, remembering display settings, and keeping the saved calibration after invalid input:

```sh
cargo nextest run -p odyssey-desktop --features sim \
  -E 'test(saving_replaces_a_screen_and_a_rejected_calibration_keeps_it)'
```

Zeroing subscribes to tracking for the selected display's valid saved calibration. Changing screens replaces that request and clears tracking history; leaving Zero drops its request. Independent client subscriptions keep their requested screens active until their streams close.

CLI calibration initialization runs on the foreground executor, outside platform callbacks that may hold an X11 display borrow. Calibration saves stay owned by the wizard task. If a write fails, review must stay available so the save can be retried, and Back or Escape must not reset the accepted result while a save is in progress.
