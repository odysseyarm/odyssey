# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Trackers send every sample of their motion sensor to the app instead of 100 averages a second. ATS Lites take 1000 a second, and ATS VMs now take 800. The aim of an ATS VM trails less, because its sensor no longer smooths motion so much. It can also need a higher impact threshold. Trackers, dongles and marker boards need the firmware that comes with this version. Until you update one, Odyssey offers its update and nothing else.
- The aim is steadier and trails less while you move a tracker, because Odyssey knows when each camera frame was taken. Every tracking event that apps get now carries the tracker's time. Before, those that followed a camera frame had the time 0. Motion and the camera frame that comes with it now make one tracking event instead of two.
- A dongle works with one tracker and up to three accessories, so that everything the tracker sends fits. Pairing another tracker with a dongle replaces the one it has. To use several trackers at once, use a dongle for each.
- Messages, such as warnings and errors, show as text with an icon instead of in a tinted box, so they no longer look like something to select. The **Experimental** labels lost their border for the same reason.
- The sidebar has a new **Screens** page for calibrated screens, the trackers on them and their exposure. Setup is for choosing a display and tracker and checking your aim. Calibration history moved from Setup to Screens, and Setup still has a **Calibration history** button.
- Pairing a tracker is part of Devices instead of a page of its own. **Pair tracker** opens the steps at the top of the page, with the buttons for each step beside it. The steps no longer tell you to press a button on the tracker, because its button only turns it on and off. The computers and dongles a tracker is paired with are in its **Advanced settings**.
- Devices shows each dongle once, in one line that says whether its tracker is connected and how many accessories are. A firmware update or a problem shows under that line, and the rest is in its **Details**. Before, they were spread over a firmware card, a connection card and the pairing page.
- Devices lists trackers one per line with their screen, exposure, battery and connection. Trackers with a problem or a low battery come first. With more than five trackers you can search the list or show one screen. Select a tracker to open it beside the list, with its firmware update, its screen, its exposure, and its sight offset and shot delay. **Advanced settings** has the rest: camera and shot detection, the camera preview, how the tracker connects, and its pairings.
- To change several trackers at once, tick them on Devices and choose a screen or where their exposure comes from. **Undo** puts each one back to what it had.
- With more than five trackers, the lists in Setup and Zero tracker have a search, scroll in their own space and keep the chosen tracker at the top.
- USB diagnostics moved from Devices to Settings. Devices links to them when nothing is connected. Settings also shows when a newer Odyssey app is available.
- Accessories sorts by what an accessory does: marker boards light a screen, and shot sensors report shots for a tracker. Your paired ones come first. The connection, **Pair again**, **Reset automatic mode** and **Forget accessory** are under each accessory's **Settings**.
- A tracker stays on its screen until you move it. The Screens page has a card for the screens that a tracker can aim at without being moved. It draws each screen with its markers and the trackers under it. Aim at a screen and both light up, so you can see that it works and which tracker you are holding. **Move all trackers here** brings every tracker to a screen. Select a tracker to open it on Devices, where you can move only that one. Each screen's calibration history is in the card's menu. Each move offers **Undo**. Trackers that aim at no screen get a warning at the top of the page.
- Odyssey puts screens together only when a tracker can tell them apart. Before, it did so with every screen that had the same marker power, and a tracker could take one screen for another.
- **Play** on the Games page moves your tracker to the game's screen when it is on another one, and offers **Undo**. With several trackers connected, it asks first.
- When the tracker you chose in Setup is on another screen than the display you chose, Setup says so and offers to move all trackers or only that one. Automatic calibration offers the same after it saves a screen.
- Pages and panels show a thin scrollbar while you scroll, when you point at the right edge, and for a moment when there is more below.
- These steps no longer ask first. They happen right away and offer **Undo**: moving trackers, restoring an earlier calibration, replacing a calibration with automatic calibration, removing a zero, and going back to the zero you last saved.
- Zero tracker closes without asking when a zero isn't saved. Setup then says so and has a **Go back** button. The zero stays in use until you close the app.
- Zero tracker keeps **Save zero**, **Go back to saved zero** and **Remove zero** together under the zero button. The sight offset and shot delay are below them.
- The sight offset drawing on Zero tracker shows the tracker mounted on a pistol, with the distances to your line of sight. Drag it to look from another side. While you edit the sight offset, the drawing follows the numbers you type.
- The trackers on the same screens share one exposure and gain. Change them with **Edit exposure** in a card's menu on Screens, which needs no tracker, or in a tracker's settings. Trackers that aren't connected get them when they connect.
- **Exposure mode** in a tracker's settings picks what sets its exposure: **Shared** (the default), **Custom** for this tracker alone, or **Auto**, which is experimental. The values in use always show. Exposure and gain have their own save button, so **Save tracker settings** doesn't change them. A custom exposure stays with the tracker when you move it, and the message after the move offers **Use shared exposure**. A tracker with older firmware shows only the choices it supports.
- Groups and exposures from earlier nightly builds carry over, and trackers stay in the group they used. Screens that shared a group stay together unless they look the same to a tracker. **Group screens** and **Edit** are gone. Select **Switch to automatic** on a group you made to let Odyssey decide instead.
- With more than one screen, Setup shows which one each tracker is on. It also marks trackers with a custom or auto exposure.
- The exposure of an ATS Lite1 is at the top of its settings, and its buttons show there whether a change worked. Opening or reloading the camera settings no longer discards an exposure you typed.
- A tracker's settings show its sight offset and shot delay. **Change in Zero tracker** opens Zero tracker for that tracker.
- The light, noise and area thresholds are under **Marker detection** in a tracker's **Advanced settings**. These settings stay open when you click somewhere else.
- The camera and shot detection settings of a tracker come first in its **Advanced settings**, with **Save tracker settings** and **Try without saving** after the fields.
- Manual calibration asks its questions in the same order as automatic calibration: the display and the screen to save as, the markers, the screen size, then the tracker. It shows which screens already have a calibration.
- In Settings, reduced motion is a checkbox, and the app version comes last.
- On Windows, closing the Odyssey window removes it from the taskbar. Odyssey keeps your trackers connected. The first time you close the window, a Windows notification explains how to open Odyssey or quit from its system tray icon.
- On Linux and macOS, closing the Odyssey window closes it while Odyssey keeps running in the system tray and your trackers stay connected. Select Open on the tray icon to bring the window back on Setup. On macOS, clicking Odyssey in the Dock also brings it back. Without a system tray, closing the window quits Odyssey. If an automatic calibration has progress you haven't saved, closing asks whether to leave it first, and while it saves, the window closes once the save finishes.
- When you select Identify, the display number and label use the same font as Setup.
- Zero tracker zeroes on each shot while Keep zeroing on each shot is checked: aim at the center of the target and fire as often as you need, then select Save zero. Uncheck the box to fire without changing the zero. It is checked each time Zero tracker opens and is not saved. The Z key still zeroes without a shot. There is no separate Zero on next shot button.

### Added

- The sidebar has a new **Games** page for games made for Odyssey trackers. It lists each game, and you can install, update, play, and remove it there. With more than one calibrated screen, you choose which screen each game plays on, and on Windows and Wayland the game opens on that screen's display. On a computer without internet access, **Add from file** installs a game from a zip file you downloaded elsewhere, and Odyssey asks you to confirm a file it can't verify. The full Windows installer adds games from zip files only.
- A calibration stays with its monitor. On Windows and in a Wayland session, Odyssey recognizes the monitor when you plug it into another port, move it in your system's display settings, or change its resolution, as long as the picture keeps its shape. When it can't tell, Setup asks whether the selected display is one you calibrated before, instead of saying that it isn't calibrated, and the Games page says when a game's screen has no display. On Setup, you can also have the selected display use a screen you already calibrated, without calibrating again, and select **Undo** to put it back.
- Odyssey sends apps the position and direction of each tracker's zeroed sight line, so games can draw a gun or a tracer where you really aim. Apps need an SDK that reads `aim_pose`.
- Manual screen calibration places the markers at the saved calibration's positions when the slot has one, so freeform needs no moving.
- Manual calibration uses the gap between the picture and the marker case. Desktop accounts for the LED position inside each case based on which numbered edge faces the picture.
- Desktop repeats the final fit with tighter constraints if an LED moves more than 20 mm from its guide position. This limits how far the fit can shift all six markers to compensate for an error in the sight angle.
- When you change the brightness during a manual calibration, your first screen with those markers gets that brightness. If other screens or trackers use the exposure already, the result page shows both and offers to use the new brightness for all of them. Nothing changes unless you check it, and it is saved together with the calibration.
- Manual screen calibration holds the sight offset fixed while it fits the markers and the sight angle. Choose a mount preset or enter your measurements in millimeters. If the tracker has a saved offset, Desktop fills in the measured fields.
- Manual calibration shows what the tracker sees on the target screen: a small frame with a dot for each bright spot while six markers aren't in view, and a sentence that says how many markers are in view and how to move so all six fit, such as stepping back or aiming a little left. It also names extra bright spots from lamps and windows.
- Calibration asks for the marker power: **Low power** or **High power**. The question mark beside the choice shows how to tell from the wires. Desktop suggests low power for a TV or monitor and high power for a projector. Earlier calibrations remain low power until you recalibrate.
- One tracker can aim at up to six screens, and you don't have to set anything up. The screens need the same marker power and exposure, and a different marker arrangement on each. When only the exposure differs, Screens offers **Use the same exposure**. Select **Check** and point at each screen from where you play to check that the tracker sees its markers.
- To keep a tracker to some of your screens, open its **Advanced settings** on Devices and select **Choose** under **Screens this tracker uses**. Screens that don't go together are greyed out and say why. Tick several trackers in the list to choose for all of them. **Automatic** goes back to all of the screens.
- When two screens look the same to your trackers, Screens shows which marker to move and how far, with an arrow. Until you move it and calibrate that screen again, a tracker works on one of the two at a time. A warning symbol beside **Screens** in the sidebar stays until it is fixed.
- Trackers without fixed exposure support can move between screens too. They keep the same exposure on all of them.
- Desktop shows the name you gave each tracker. If you haven't named it, look for its model and the last four digits of its address. Select the tracker on Devices and open **Advanced settings** to see the full address.
- When a tracker reports that it can't use a feature, Desktop explains why the control is unavailable.
- Setup offers manual screen calibration without a depth camera. Desktop fills in the screen size from the display's last calibration or what the display reports, or you enter it in inches as on the box. With a measured sight offset of at least 3 cm, you can leave the size empty and Desktop estimates it from the offset. Match the six markers to the guides. Choose **Top and sides** if the bottom edge is blocked or reflections interfere. Drag any guide to adjust the layout in **Freeform**. Right-click a guide or press R to turn a marker, and Desktop treats the layout as Freeform. The highlighted numbers match the edges on the back of each marker.
- Hold your aim on each target until the ring fills. You don’t need to fire. **Screen fit** reports the root-mean-square distance on the screen between the observed and fitted marker positions across 12 holds. **Aim check** reports the root-mean-square distance from the three remaining aims to their targets. Both distances are in millimeters.
- Choose **Save screen and zero (Recommended)** to save the fitted angle and replace the tracker's saved sight offset with the one you chose. Choose **Save screen only** to keep the tracker's saved sight offset and zero. **Zero tracker** adjusts the angle without changing the saved offset, and its sight offset card says where to change the offset.
- Turn on reduced motion in Settings to skip transitions and pause repeating animations. The calibration ring still shows how long you have held steady.
- Setup shows when Odyssey last adjusted the selected display's calibration automatically. Open Calibration history to see which markers moved, how far they moved, and which earlier calibrations you can restore.
- Enable Remote control in Settings to select a display and tracker from a phone or laptop on the same private network and start calibration or Zero on the TV.
- Setup links to the release page when a newer Odyssey app is available. Stable builds check Stable releases. Nightly builds check both channels. Offline mode and the full Windows installer skip the check.
- Desktop shows Bluetooth controls for marker boards it detects over Bluetooth. Standard boards use USB for diagnostics and firmware updates.
- The bar at the top of every page shows a mark for each tracker, dongle and accessory: green when connected, gray when ready, blue while connecting, an amber exclamation mark when it needs a firmware update, an app update or a USB cable, and a red cross for an error. Hover a mark for its name, its status and the specific problem, or click it to open its page. When the marks don't fit, the largest kind becomes a single count.

### Fixed

- Zero tracker uses the right aim for shot delays longer than about 0.7 seconds. Before, Odyssey didn't keep the aim for long enough and took one from too close to the shot.
- With one screen above another, a tracker now switches between them when you aim from one to the other. Before, it stayed on the first one. When the two are close together, it also takes one for the other much less often.
- **Set up dongle** no longer stops with "No unique factory DFU serial port was found on the selected USB port" on some Windows computers, depending on which USB port the dongle was plugged into.
- A dongle that can't connect no longer keeps other trackers and dongles from showing up. This could happen right after **Set up dongle**, and Odyssey then found nothing more until you restarted it.
- The log file includes crashes.
- Opening Odyssey while it is already open no longer moves the log of the running one to `previous.log`, which deleted the log before it.
- Opening Odyssey while it is already open but not responding now shows a message that says so. Before, a second window opened and never found anything.
- Escape closes Zero tracker. It had no effect before.
- Choosing where the exposure comes from for a tracker that never had a shared exposure now shows and stays after the tracker reconnects.
- A tracker that had auto exposure turned on from another computer starts on the shared exposure like any other new tracker.
- Recalibrating a screen with high-power markers starts with **High power** selected instead of **Low power**.
- Devices shows the battery level of ATS Lite trackers again.
- When a tracker sees a screen's markers but doesn't track, the log records the marker positions and the tracker's tilt, so the cause can be found from the log alone.
- Setup and the manual calibration page mark manual calibration as experimental and low accuracy.
- Calibration history shows for every calibrated screen, and both manual and automatic calibration keep the calibration they replace there, so you can restore it. The history says Recalibrated for those entries.
- Manual calibration names each target by where its dot is, for example Left edge or Top right corner, and says No tilt instead of Keep level. Before, it described where to hold the tracker, which contradicted the dot.
- The exposure and gain fields on Screens and in tracker settings have Dimmer and Brighter buttons. They step both values along the same brightness scale as manual calibration. A screen without saved values starts from 4000 µs and gain 4.
- Tracker settings no longer read the exposure every half second, which paused the tracker's data and made Zero tracker stutter.
- Desktop waits longer between attempts to reach a marker board or accessory that is switched off, so the attempts take less radio time from your trackers. An accessory paired with an Odyssey dongle connects as soon as you switch it on.
- Zero tracker lets you edit the selected tracker's sight offset without running manual screen calibration. Select a mount preset or enter your measurements, including 0. The next zero uses the edited offset, and **Save zero** keeps it. Your edit stays in place if the tracker disconnects before you zero.
- A sight offset field you leave blank uses the value shown in gray, on Zero tracker and in manual calibration.
- Manual calibration lets you change the tracker's brightness while you aim. Select the Up and Down keys on the target screen to step through one brightness scale that raises exposure first and then gain, and the target shows the exposure and gain behind it. Odyssey gives the tracker its own settings back when the calibration ends or you cancel it. Trackers without fixed exposure support show no brightness control.
- Manual calibration keeps each LED at least as far outside the picture as the case orientation and bezel gap require.
- Manual calibration reports Unusable when the held-out aim error exceeds 100 mm RMS. Desktop shows the screen fit and aim check for both Very poor and Unusable results but does not allow either to be saved.
- When manual calibration can't fit your aims, the message now says which check failed: the six markers not fitting one pose, the markers far from where the screen shows them, the aims not sharing one sight line, or the sight line far from the tracker's axis.
- Manual calibration no longer requires you to step back for the far targets. It says the result is better when you use a different distance for each aim, and it still checks the result against independent targets.
- Manual calibration tolerates a shaky hand. The hold compares each reading with the running average of the hold instead of its first reading, accepts about three times the movement it did, and ignores one or two stray readings in a row. The sample it takes is that average.
- Manual calibration accepts a wider tilt. A level aim accepts up to 20° either way, and a tilted aim accepts 13° to 40° toward the side shown. The prompt says "Tilt about 25°". When the tilt is outside that range, the target says which way to tilt.
- Tracker updates show a progress bar while sending firmware. Desktop no longer offers the same update again when only Bluetooth firmware build metadata differs.
- Accessories tells you when a marker board needs a firmware update or requires a newer version of Odyssey. The message stays visible after the board disconnects.
- An ATS Lite1 replaces a saved frame rate, gain, exposure time or maximum spot area of 0 with its default when it starts, and Desktop's sensor settings no longer accept a frame rate of 0. Applying the sensor settings now writes only the fields you changed. Before, it wrote back the exposure and gain the tracker had adjusted by itself, which made them the stored setting and kept the tracker from lowering them again.
- A USB update that installs a new update mode on an ATS Lite waits for the tracker to confirm it before continuing. Before, Desktop took the tracker back into update mode too early, the tracker kept its previous update mode, and the update failed with "Update mode didn't install as expected". If update mode refuses the new version because the previous one is still unconfirmed, Desktop lets the tracker confirm it and tries again instead of reporting "The device is in an invalid state".
- When a tracker needs a firmware update, Desktop uses its USB connection even if the dongle also sees it. Unplugging the cable leaves the tracker listed over Bluetooth. Desktop checks the bootloader version the tracker reports over USB before recommending a factory update.
- The USB instructions stay inside the device card even when the firmware version includes a long nightly build number.
- Load defaults in an ATS Lite1's sensor settings sets 4000 µs exposure, gain 4 and a maximum spot area of 500, matching the tracker's firmware, instead of 2000 µs, gain 2 and no area limit.
- An ATS Lite1's sensor settings accept gain 1 to 8 and show the amplification each gives, 4x to 32x. Exposure below 100 µs is written as 100 µs, because the sensor exposes 1000 µs for a register value of 0.
- On wide windows, Setup now shows the display picker beside the tracker controls so you can reach Zero tracker without scrolling past the display diagram.
- Screen calibration asks the marker board of the screen being calibrated to turn its markers on while the camera looks for them, and says whether the board is connecting, connected or can't be reached. Calibration preselects Screen 1 unless the display was last calibrated as another screen.
- Moving a marker board back to this computer's Bluetooth on Linux works after it was paired with a dongle.
- Trackers update only over USB. A tracker behind a dongle shows Plug in USB. When the tracker's firmware supports nRF DFU data objects, Desktop checks progress every eight packets and at the end of each object instead of waiting for every packet. Other trackers update in update mode.
- A tracker whose marker reports this Desktop can't read is flagged as needing an update, even when its other reports still work.
- On Linux, Desktop no longer logs a warning about a missing system font at startup.
- Installing a newer Odyssey on Windows keeps offline mode on when it was turned on with `OFFLINE_MODE=1`. Before, the update turned it off. Pass `OFFLINE_MODE=0` to turn it off.
- Automatic calibration reads the size that a monitor or TV reports. Before, it said "Couldn't read the display size" for every display.
- On Windows, displays with different scaling no longer overlap in the display picker, and automatic calibration no longer asks you to move its window off a display that it isn't on.
- The question whether to leave an automatic calibration keeps clicks and keys from the page behind it, and Escape cancels it. Before, Escape discarded the calibration and Enter could save it. If the calibration is being saved, Odyssey goes to the page you chose once that is done.
- Changing the camera brightness right before you select **Next** in automatic calibration no longer restarts the camera in the middle of the next step.
- In automatic calibration, Enter presses the button that you moved to with Tab instead of the main one.
- An automatic calibration that has started stays with its display and screen number when a display is connected or turned off.
- Automatic calibration gets the size right on screens wider than 4:1 or narrower than 1:2 when you type the diagonal, and accepts the width and height you type. Before, a 48:9 screen was saved about a third too tall.
- Zero tracker no longer uses an old aim for a shot just after a tracker's clock starts over, about every 71 minutes.
- **Recover dongle** works after a dongle update was interrupted. Before, it failed every time until you unplugged the dongle.
- A tracker that points away from the screen no longer shows up as aiming at it. Before, games and Odyssey could briefly get a mirrored aim, often in the middle of the screen.
- On Linux computers with two Bluetooth adapters, accessories no longer disconnect every few seconds. Odyssey uses the first adapter that is on, unless you choose one. A tracker's list of paired computers shows **This computer** for either adapter.
- On Linux computers where the Bluetooth service isn't running, Odyssey no longer opens a new system bus connection every two seconds. After some minutes, that could keep your other programs from connecting to the system bus.
- Pairing, resetting or updating a marker board no longer fails with "Accessory operation already in progress" while Odyssey checks its version.
- A brief fault on the USB connection no longer disconnects a tracker or dongle.
- After **Cancel**, you can pair again right away. With some dongles, pairing then did nothing for up to two minutes.
- A tracker found at the very end of the pairing time no longer shows as timed out while it still pairs.
- A tracker on a cable reconnects by itself when its USB connection fails. Before, it stayed listed but stopped aiming until you plugged it in again or restarted Odyssey.
- A tracker or marker control board on USB that doesn't respond no longer keeps other trackers from showing up, and unplugged trackers leave the list right away.
- Saving the zero of one tracker no longer changes the saved zeros of your other trackers. Before, it also saved zeros you had only tried, and deleted the saved zero of a tracker whose zero you had removed.
- Saved zeros and shot delays are no longer lost when Odyssey or the computer stops while saving. If the file with them is damaged, saving now fails instead of replacing it.
- A shot magazine or MantisX stays connected when a dongle needs more than one try to connect to it. Before, the failed try ended the good connection, again and again.
- A shot magazine or MantisX that you switch off no longer stays shown as **Connected** when it uses this computer's Bluetooth, and it connects again when you switch it on. Before, its shots didn't count until you restarted Odyssey.
- Accessories on this computer's Bluetooth connect again after a brief Bluetooth fault. Before, some stayed disconnected until you restarted Odyssey.
- Shots count when an accessory moves between the default Bluetooth connection and the same adapter chosen by name.
- On Windows, accessories work again after you turn Bluetooth off and on, and Odyssey no longer uses a little more memory every second.
- A dongle keeps finding accessories when many of them are around.
- A marker board that is connecting no longer starts over when you use another screen or a second app uses the same one.
- Accessories no longer lists what a dongle hasn't heard for a minute, and a saved marker board that is off shows as **Not within range** again.
- When a shot accessory can't connect, Accessories asks you to check that it is on and within range. Before, it told you to unplug the dongle or turn Bluetooth off.
- A marker board whose firmware doesn't match your version of Odyssey now says so over a dongle. Before, the message blamed the dongle's firmware.
- You can pair another marker board with a dongle that has paired with six before, if you no longer use one of those with it. Odyssey then drops the oldest one you don't use. Before, the seventh board never paired, even after **Forget accessory**. The dongle needs the firmware that comes with this version.
- A marker board that you updated over USB shows its new firmware version. Before, Accessories could keep showing the old one and offer the update again.
