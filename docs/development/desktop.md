# Desktop development

Odyssey Desktop is the GPUI application for the device workflows. It runs the Odyssey hub service in its own process and calls it directly ([Hub API](hub-api.md)). Simulator and GUI checks say nothing about physical devices, so don't cite them as hardware test results.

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

The menu has one page for each thing people come to do:

- **Home** shows one next step at a time (`views/home/next_step.rs`): connect a tracker, choose a display, calibrate it. Once that is done, it is the place to zero, which people do often, so **Zero tracker** and the displays to choose from are always there. When the tracker is on another screen than the chosen display, it offers to move it. With more than five trackers, the list gets a search and scrolls in its own space, and the chosen tracker stays above it. The list in Zero tracker works the same way (`views/zero/tracker_choice.rs`), so its controls stay on the screen.
- **Screens** has a picture of every calibrated screen, alone or grouped, with the trackers under the one they aim at. A menu has the exposure they share and each screen's calibration history.
- **Devices** has a tile for each tracker, dongle and accessory, and for this computer's Bluetooth. Marker boards belong to a screen, and shot sensors to a tracker. Select a tile to open the device's own page with its firmware, updates, pairings and settings. With more than five trackers, they are a list instead, which can also change several at once. **Add a device** pairs a tracker with a dongle, or an accessory. A tracker and its dongle are both plugged in for this, so the hub makes a key and gives it to each of them (`MuxDevice::pair_tracker` in `odyssey-usb`), without a pairing mode or a radio. When a tracker that isn't paired and a dongle are plugged in, Home and Devices show that card without being asked. `views/devices/pairing/offer.rs` decides when: only for a tracker that doesn't reach this computer without its cable yet, and never again after somebody closed the card, until the app restarts. A dongle that is paired with another tracker is offered only after 15 seconds without that tracker, and it never pairs without a click.
- **Settings** holds everything about the app itself, and USB diagnostics for a device that doesn't show up on its own page.

Closing the main window quits Odyssey, and with it the hub that games use. `Shell::can_quit` asks first when somebody would lose something: a calibration or a zero that isn't saved, a tracker that a game is using, or a firmware update that would stop halfway. It says which. There is no tray icon, because people didn't notice that Odyssey still ran.

Calibration and Zero tracker open from Home and aren't in the menu. Zero tracker keeps zeroing, saving, undoing and removing together. The sight offset and shot lookback are set once for a mount, so they come last. Put a new feature on the page for the thing it changes, and have other pages link to it instead of repeating its controls.

## Calibrating with a phone

Calibration takes its pictures with a phone or with a depth camera, and its first step asks which. **Phone** is chosen unless a depth camera is plugged in. Three photos replace the steps for positioning and measuring, and the review and saving are the same.

The QR code opens https://odysseyarm.com/tools/calibrate/. Browsers allow a live camera only on a page from a secure address, which a computer on a home network doesn't have. The code also holds the screen's size, the computer's addresses, a random key and the fingerprint of a certificate. They come after the `#`, so the website never receives them.

- **With a network:** the page connects to the computer directly, over an encrypted WebRTC data channel. No server takes part, because the code already has the computer's half of the handshake. The phone measures the screen itself and sends the result and one photo for the review.
- **On different networks, or on guest Wi-Fi that keeps devices apart:** the phone encrypts the result with a key from the QR code and leaves it on odysseyarm.com. Desktop looks there every two seconds while **Photos** or the review is open. The website keeps the result until Desktop has it, for ten minutes at most, and can't read it. Desktop doesn't look there without the `phone-drop-box` feature, which the full installer leaves out, or when it has to stay offline.
- **Without internet:** the computer can join the phone's hotspot, or the phone can share its connection over USB. **Photos** notices a new network within a few seconds and puts its address in the QR code. The phone scans the code again and keeps its result.
- **When nothing connects:** the phone shows the result as a code of 20 characters, and **Photos** has a box for it. On a computer with one display, press Esc to leave the dots first. The code rounds the result, which moves the aim by about 1 mm. The shape of a projected picture doesn't fit in a code, so a projector needs one of the connections above, or the photos themselves.
- **Without internet on the phone:** the page saves itself on the phone the first time. It opens from there from then on, and changes to a newer version as a whole when the website has one. A phone that never opened it can use the same page from the computer, from a second code on **Photos**. It opens the camera app for each photo, and the computer measures. This connection is not encrypted.
- **In offline mode:** nothing sends anyone to odysseyarm.com. The code between the dots opens the page from the computer, over its first private network, and **Photos** has the codes for the other networks. Without a network there is no code, only **Choose photos**. A network that the computer joins later adds it.
- **Without any connection:** **Choose photos** on **Photos** takes pictures from the camera app that were copied to the computer, and files can be dropped there too. Desktop finds out from the dots which one was taken from the left, the middle and the right. Several from one place make the result more exact. A photo that the phone saved turned is shown with the screen upright, by where the dots say its top left corner is. It reads JPEG only, and explains how to get that from a phone that saves HEIC. When another light looks like a marker, the person chooses the six markers in Desktop.

Both connections use port 8766 when it is free, TCP for the page and UDP for the link. They are open only while the photos are taken or reviewed, on private networks, and only for phones with the key.

`odyssey-phone-capture` has both sides: the page, what it does on the phone, and Desktop's end. The website builds the page from a pinned commit of this repository. The code, the messages and the typed code share one format version, `invite::VERSION`. The page only works with a Desktop of the same format version, and otherwise says which of the two needs an update. So when the version changes, update the website together with the Desktop release.

The page is plain JavaScript in `src/web`, with types in comments that TypeScript checks. `types.ts` has the types of what Rust sends. A test writes it: run `WRITE_TYPES=1 cargo test -p odyssey-phone-capture knows_the_types` after changing one. `nix build .#checks.x86_64-linux.phone-page` checks the page and runs its tests in `tests/web`.

`odyssey_autocalib::phone` finds the dots and the marker lights in each photo and turns three photos into a calibration. It returns an error instead of a doubtful one.

- The live page looks like a camera app and fills the phone. It takes each photo by itself after the phone was held still for a second, and a ring around the shutter shows that it's coming. The shutter takes one right away.
- The live page suggests turning the phone when that makes the screen clearly bigger in the picture, which makes the result more exact. That is sideways for most screens, upright for one that is taller than wide, and neither for a square one. It asks for three seconds and then takes the photos anyway, for anyone who can't turn the phone. How the phone is held shows in the picture, because a page doesn't turn with a phone whose rotation lock is on. On Android the page turns by itself, in full screen. An iPhone allows neither.
- The page takes three pictures from each place. The phone's stabilization shifts each a little differently, so together they show better where the middle of the lens is. The photos from the camera app are single ones.
- Photos can't show how big the picture is, so the first step has to know its size: from the display, typed in, or measured by hand. If a TV crops the picture, the page says so.
- The live page reads the phone's motion sensor for each picture. Together with where the picture was taken from, that shows which way is down for the screen, and so how it leans. The tracker needs this to keep its aim while it sees no markers. Some browsers, such as Safari on an iPhone, ask the person first. Without the sensor, and for photos from the camera app and typed codes, the screen counts as upright, and the review says so. Browsers differ in how they turn the camera's picture when the phone is held sideways, so the solver goes by the turn that has the screen upright.
- A TV's picture is a flat rectangle, and the solver relies on that. A projector's can be crooked, and its screen can have waves. With **Projector** chosen, the solver works out where each dot is, and the calibration's `surface` holds the shape. Only dots show the shape, so they go closer to the edges there, and the QR code is smaller.
- When another light looks like a marker, the page asks the person to choose the six markers. They can also correct a finished result that way. When there are only six lights but one is doubtful, it only asks whether these are the markers. It doesn't ask when one of them has another color than the rest, because that light can't be a marker.
- With the room lights on, a marker can be too faint to tell from everything else. When only markers are missing, the live page looks at the same picture again in full detail. When two photos show a marker and the third doesn't, the solver looks where it has to be, and goes by color there too. If a marker may still be missing although six lights look like markers, or one of the six looks different in one photo, the page asks whether those are the markers, because taking the same photo again may never help.
- The hub lights the markers while the photos are taken and until the calibration is saved.

A depth camera measures from the middle, the left and the right too. Its depth only gives the screen's plane and the size, because depth is noisier than a screen's waves are high. From one spot, a marker 1 cm in front of the picture looks like one a little to the side, and the aim is then about 5 mm off for someone who stands to the side. Several spots show where each marker and each dot is. The camera's motion sensor tells which way is down. Without it, or when the spots contradict each other, the screen counts as upright here too, and the review says so.

- `odyssey_autocalib::session` measures one spot at a time and keeps the finished ones (`keep_spot`), which can go on to another camera session. Each new spot is checked against the earlier ones, so only a bad one has to be measured again.
- The `spots` module puts them together. It uses the same fit as the photos (`views`), with a lens that is known and markers that the infrared camera sees. The `surface` module turns the dots into the shape for both.
- The first step also offers **One spot**, which is quicker. It takes the screen to be flat and the markers to be level with the picture. A projector's picture can still be crooked or bent by its lens, but waves are only right as seen from that spot.

To try the page without Desktop, run `cargo run --release -p odyssey-phone-capture --example phone_page`. To measure the accuracy on simulated photos, run `cargo run --release -p odyssey-autocalib --example phone_bench`, with `projector` at the end for projected pictures and `pictures=1` for single photos.

## The list of trackers

**Devices** has to work with dozens of trackers, so more than five are a list, in which each takes one line: its name, screen, exposure, battery and connection. The screen shows only when there is more than one to be on. Trackers with a problem come first and say what it is. The rest are in order of name, so a line stays in place when a tracker reconnects. The list has a search, and a button for each screen or group and for the trackers with a problem.

Selecting a tile or a line opens that tracker's page. Ticking lines shows buttons under the list that move all of them to a screen or change their exposure. Those changes apply right away and leave a message with **Undo**, which puts each tracker back to what it had. A tracker that already has the chosen screen or exposure is left alone, unless its exposure failed to apply. `views/devices/entry.rs` decides what a line says and the order, and `views/devices/changes.rs` makes the changes.

A tracker's page starts with what people change: its screen, its exposure, and its sight offset and shot lookback. The last two only show there, and **Change** opens Zero tracker to set them, because a new sight offset needs a new zero. The camera preview has a row of its own. Everything else is in **Details**, which is closed each time the page opens: camera and shot detection, and what it is paired with. There is no separate simple mode, so nothing is hidden without a place to find it. Put a new setting in **Details** unless most people need it, and if it can make one tracker act differently from the others, also show that on its line. `views/devices/device_row.rs` puts the settings in order.

The tile of a dongle or of the computer's Bluetooth says what it carries, plus anything to act on. Its page has its trackers, firmware version, pairing buttons and limits. A dongle can't be named. It is called after its tracker, so that nobody has to keep two names in step (`dongle_name` in `views/device_label.rs`). The end of its serial number is added only when two dongles would be called the same, and the whole number is on its page.

## Screen groups

A tracker can aim at several screens without being moved. Odyssey works out which ones go together, so nobody has to put them in a group: screens go together when they have the same marker power and the same exposure, and a tracker can tell them apart. A tracker stays on its screens until someone moves it, and it goes along when its screen joins others. A new tracker starts where every tracker was last put together.

In the code, screens that go together are a `ScreenGroup`. The user interface doesn't use that word. It names a group by its screens, such as "Screens 2 and 3". A group has one marker power, and one exposure and gain that its trackers share. A tracker looks only for the screens in its group, so aiming at another one of them doesn't change its camera settings, and a screen outside it isn't tracked.

A tracker knows a screen only by where its six markers are. Two screens with the same arrangement never go together, and neither do two that a tracker could take for each other from some place in front of them. `crates/odyssey-hub-server/src/look_alikes.rs` compares them with the tracker's own matcher. The app then says which marker to move and how far. That warning is on **Screens**, on **Home** and at the end of a calibration, and a symbol beside **Screens** in the menu stays until it is fixed. [Placement for several screens](../../crates/odyssey-autocalib/MARKERS.md#placement-for-several-screens) has the rules.

When calibrating a screen, select the power your markers use: **Low power** with two wires connected, or **High power** with the third wire connected too. Use these names everywhere, and leave the wiring to the question mark beside the choice. Desk and TV setups start with low power selected; projectors start with high power selected. These are suggestions, not wiring detection.

The hub keeps screens and calibrations consistent (`ScreenGroups` in `crates/odyssey-hub-common/src/config/screen_groups.rs`):

- A new screen starts with the exposure of the first group that has the same marker power, so it joins that group unless it looks like one of its screens.
- Screens with high-power markers use 500 µs and gain 1 until someone sets an exposure, because these markers are too bright for what a tracker starts with. Screens with low-power markers have no exposure of their own until then, so each tracker keeps its own.
- Groups join as soon as nothing keeps them apart, such as when a marker was moved or the exposures became the same. The trackers of both are then on the joined group.
- A screen that no longer fits leaves its group, and keeps the exposure. Of two screens that look alike, the first one stays.
- A screen that gets another marker power takes the exposure of that power. When it is the only one in its group, its trackers stay with it.
- Groups that someone made in an earlier version stay as they are, except that a screen that looks like another one in the group is left out. **Switch to automatic** lets Odyssey place their screens.

Someone can also choose the screens of one tracker, in its **Details** on **Devices**, or of several at once by ticking them in the list. **Automatic** is the default and means every screen of the group. **Choose** keeps a tracker to the ticked screens, for example when two people play side by side. A screen that doesn't go with the ticked ones is greyed out and says why. The choice is saved with the tracker (`TrackerGroups::screens`) and changes no group, so other trackers don't lose a screen to it. Moving the tracker ends it. While every known tracker has its own screens, two that look alike get no warning.

The **Screens** page has a card for each group, side by side when the window is wide. It draws each screen with its markers, and the connected trackers under it. A screen and a tracker light up while the tracker aims there, and the tracker moves to another picture when it turns to that screen. So you can see that a screen works, and which tracker you are holding. A tracker that aimed at none of the card's screens yet is below all of them. Selecting a tracker opens its settings on **Devices**. A screen has room for eight trackers. With more, the last place counts the rest and opens **Devices** with all of the card's trackers, and the ones that are aiming always show.

A screen lights up only while the aim point is on it (`views/screens/aim.rs`). The hub goes on tracking from the motion sensors for a few seconds after the markers disappear, so an event alone doesn't mean that the tracker sees them. The page can't know whether the markers are on, and doesn't say. Marker boards that Odyssey controls are lit while the page is open, as they are for Zero tracker.

What people rarely need is in the card's menu, with the marker power and the shared exposure at the top. Keep it that way, so the page stays a picture. **Move all trackers here** also moves trackers that aren't connected, and shows only when a connected tracker is somewhere else. When only the exposure keeps a card from joining an earlier one, it says so and offers **Use the same exposure**. Earlier versions could make a group without a screen, or several with the same one. Those keep working, and **Remove** deletes an empty one.

`views/moves.rs` has what Home, Screens and the end of a calibration share: the offer to move the chosen tracker to a screen, and the message that says what changed, with **Undo**. **Games** uses it too: **Play** moves the connected tracker when it can't aim at the game's screen. With several trackers connected, it asks first, because someone else may be using them.

In a tracker's settings on **Devices**, **Exposure** picks what sets its exposure and gain. **Shared** uses the values of the screen it is on and is the default. **Custom** gives the tracker a pair of its own, which it keeps when it moves, and **Auto**, which is experimental, lets the tracker adjust them. The choice applies and is saved at once. The fields always show the values in use, and they are read-only for **Auto**. Their save button names who gets them: every tracker on the screen, or this one. **Save tracker settings** leaves them out. **Home** marks every tracker that has a custom exposure or uses auto exposure with a badge, because someone has to know it is different. After a move, the message names the trackers that keep a custom exposure and offers **Use shared exposure**. Older firmware offers only what it supports.

A tracker holds one exposure and gain at a time, so applying the shared pair replaces its own. The hub keeps the tracker's own pair in `named_screen_groups` meanwhile. It answers for that pair when the tracker's settings read or write it, puts it back when the tracker stops sharing, and swaps it in while the tracker saves its settings to flash.

**Edit exposure** sets the shared exposure and gain without a tracker, and applying it turns off auto exposure. Trackers that aren't connected get it when they connect. To check a screen, select **Check the markers** in the card's menu, and from where you play, aim at it until it shows **Markers detected**. The steps and results show only after you select it. This confirms the tracker saw all six calibration markers there; repeat the check when the lighting or your position changes.

Applying a shared exposure requires firmware that supports fixed exposure presets. Other trackers can move too, but keep one exposure, so use the same marker power on every screen you want to track with them.

The hub saves all of this in its UI state as `named_screen_groups`. Two kinds of older files are converted once: `screen_groups`, which had one group per marker power, and a `named_screen_groups` without `separate`, from when screens with the same marker power shared a group without asking. Screens that shared one stay together, unless they look alike (`ScreenGroups::keep_up`).

## Undo

The style guide's [Undo and confirm](../design/README.md#undo-and-confirm) section says when to offer **Undo** and when to ask first. What each **Undo** needs is kept until the next change of the same kind:

- **Moved trackers, and grouped, renamed or separated screens:** the hub keeps where every screen and tracker was before the last such change (`ScreenGroupStore::undo`). It refuses to undo when a screen or tracker moved since.
- **Restored calibration:** `session::restore` swaps the calibration in use with one from the history, so none is lost. `session::undo_restore` swaps them back.
- **Replaced calibration:** calibration adds the old one to the history before it saves. **Undo** restores it, puts back which screen each display had, and returns to the result, which isn't saved any more.
- **Zero:** the hub keeps the zero that the last reset or removal replaced until the tracker is zeroed again, even if the tracker disconnects in between (`UndoZeroChange`).

Closing Zero tracker keeps every tracker's state in memory, so opening it again continues where it was. Home shows a zero that isn't saved.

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

Every pull request runs it on Linux as part of `nix build .#checks.x86_64-linux.host-tests`, on a virtual display with a software graphics driver.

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

Home should show a 1280 × 720 display. The test checks that the button for the next step fits on Home without scrolling.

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
