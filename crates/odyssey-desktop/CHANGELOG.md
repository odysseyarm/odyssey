# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- The sidebar has a new **Screens** page for screen groups, exposure and calibrated screens. Setup is for choosing a display and tracker and checking your aim. Screen groups and Calibration history moved from Setup to Screens. Setup still has a **Calibration history** button, and it shows a group switch when more than one group has screens.
- Pairing a tracker is part of Devices instead of a page of its own. **Pair tracker** opens the steps at the top of the page, with the buttons for each step beside it. The steps no longer tell you to press a button on the tracker, because its button only turns it on and off. The computers and dongles a tracker is paired with are in its **Settings**.
- Devices shows each dongle once, with its firmware, any update, its paired trackers and its accessories together. Before, they were spread over a firmware card, a connection card and the pairing page.
- A tracker's firmware update is on its row. You no longer open Advanced settings to install it. **Settings** replaces Advanced settings and holds pairings, how the tracker connects, the camera preview, and camera and shot detection.
- USB diagnostics moved from Devices to Settings. Devices links to them when nothing is connected. Settings also shows when a newer Odyssey app is available.
- Accessories sorts by what an accessory does: marker boards light a screen, and shot sensors report shots for a tracker. Your paired ones come first. The connection, **Pair again**, **Reset automatic mode** and **Forget accessory** are under each accessory's **Settings**.
- The Screens page starts with the screen groups, side by side when the window is wide. Each group shows how many connected trackers follow it and how many use their own exposure, and that count opens Devices. Each calibrated screen shows once, with its marker board and its calibration history. The steps for checking screens show after you select **Check screens**. Trackers that follow no group get a warning at the top of the page.
- Pages and panels show a thin scrollbar while you scroll, when you point at the right edge, and for a moment when there is more below.
- Zero tracker keeps **Save zero**, **Undo unsaved changes** and **Remove zero** together under the zero button. The sight offset and shot delay are below them.
- The sight offset drawing on Zero tracker shows the tracker mounted on a pistol, with the distances to your line of sight. Drag it to look from another side. While you edit the sight offset, the drawing follows the numbers you type.
- A tracker's own exposure and gain are in its settings on Devices with everything else saved in the tracker, and a screen group's are on the Screens page. The tracker's settings also pick which it uses: **From group** (the default), **From tracker**, or **Auto**, which is experimental. Each tracker saves its own choice, and reconnecting applies it. The fields for a tracker's own exposure and gain show once you choose **From tracker**. A tracker with older firmware shows only the choices it supports.
- A tracker keeps its own exposure and gain while a screen group's are in use. **Save tracker settings** saves them instead of the group's, and they come back when you choose **From tracker**.
- **Apply to all trackers** on a screen group gives its exposure and gain to every tracker and switches them all to **From group**. It says how many trackers switched, and **Undo** puts them back. Trackers that connect later use them too. A tracker in another group stays in it and uses that group's exposure.
- Setup shows a badge on each tracker that uses auto exposure or its own exposure instead of its group's.
- The light, noise and area thresholds in tracker settings are under **Advanced**.
- The camera and shot detection settings of a tracker come first in its **Settings**, with **Save tracker settings** and **Try without saving** after the fields. They stay open when you click elsewhere while you have unsaved changes.
- Manual calibration asks its questions in the same order as automatic calibration: the display and the screen to save as, the markers, the screen size, then the tracker. It shows which screens already have a calibration.
- In Settings, reduced motion is a checkbox, and the app version comes last.
- On Windows, closing the Odyssey window removes it from the taskbar. Odyssey keeps your trackers connected. The first time you close the window, a Windows notification explains how to open Odyssey or quit from its system tray icon.
- On Linux and macOS, closing the Odyssey window closes it while Odyssey keeps running in the system tray and your trackers stay connected. Select Open on the tray icon to bring the window back on Setup. On macOS, clicking Odyssey in the Dock also brings it back. Without a system tray, closing the window quits Odyssey. If an automatic calibration has progress you haven't saved, closing asks whether to leave it first, and while it saves, the window closes once the save finishes.
- When you select Identify, the display number and label use the same font as Setup.
- Zero tracker zeroes on each shot while Keep zeroing on each shot is checked: aim at the center of the target and fire as often as you need, then select Save zero. Uncheck the box to fire without changing the zero. It is checked each time Zero tracker opens and is not saved. The Z key still zeroes without a shot. There is no separate Zero on next shot button.

### Added

- Manual screen calibration places the markers at the saved calibration's positions when the slot has one, so freeform needs no moving.
- Manual calibration uses the gap between the picture and the marker case. Desktop accounts for the LED position inside each case based on which numbered edge faces the picture.
- Desktop repeats the final fit with tighter constraints if an LED moves more than 20 mm from its guide position. This limits how far the fit can shift all six markers to compensate for an error in the sight angle.
- When you change the brightness during a manual calibration and it differs from what the screen's group has saved, the result page shows both and offers to use the new brightness for that group. Nothing changes unless you check it, and it is saved together with the calibration.
- Manual screen calibration holds the sight offset fixed while it fits the markers and the sight angle. Choose a mount preset or enter your measurements in millimeters. If the tracker has a saved offset, Desktop fills in the measured fields.
- Manual calibration shows what the tracker sees on the target screen: a small frame with a dot for each bright spot while six markers aren't in view, and a sentence that says how many markers are in view and how to move so all six fit, such as stepping back or aiming a little left. It also names extra bright spots from lamps and windows.
- Calibration asks for the marker power: **Low power** or **High power**. The question mark beside the choice shows how to tell from the wires. Desktop suggests low power for a TV or monitor and high power for a projector. Earlier calibrations remain low power until you recalibrate.
- On the **Screens** page, sort calibrated screens into groups and choose which group a tracker follows. Add a group, name it, choose its marker power, and pick its screens. You can rename a group, change its screens or remove it, and a screen can be in more than one group. All screens in a group use the same marker power and share one exposure and gain, so the tracker doesn't change camera settings as you aim between them. Point at each screen from where you play to check that the tracker sees its markers.
- A new calibration joins the first group with its marker power. If there is none, Odyssey adds a group called Low power or High power. Groups you saved in an earlier nightly build keep their exposure and gain under these names.
- Trackers without fixed exposure support can switch screen groups too. They keep the same exposure for all of them.
- Desktop shows the name you gave each tracker. If you haven't named it, look for its model and the last four digits of its address. Open the tracker's **Settings** on the Devices page to see the full address.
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

- Choosing where the exposure comes from for a tracker that never had a group's exposure saved now shows and stays after the tracker reconnects. Before, Desktop kept showing **From group**.
- A tracker that had auto exposure turned on from another computer starts on **From group** like any other new tracker.
- Recalibrating a screen with high-power markers starts with **High power** selected instead of **Low power**.
- Setup and the manual calibration page mark manual calibration as experimental and low accuracy.
- Calibration history shows for every calibrated screen, and a manual calibration keeps the calibration it replaces there, so you can restore it. The history says Recalibrated for those entries.
- Manual calibration names each target by where its dot is, for example Left edge or Top right corner, and says No tilt instead of Keep level. Before, it described where to hold the tracker, which contradicted the dot.
- The exposure and gain fields on Screens and in tracker settings have Dimmer and Brighter buttons. They step both values along the same brightness scale as manual calibration. A screen group without saved values starts from 4000 µs and gain 4.
- Tracker settings no longer read the exposure every half second, which paused the tracker's data and made Zero tracker stutter.
- Desktop waits longer between attempts to reach a marker board or accessory that is switched off, so the attempts take less radio time from your trackers. An accessory paired with an Odyssey dongle connects as soon as you switch it on.
- Zero tracker lets you edit the selected tracker's sight offset without running manual screen calibration. The next zero uses the edited offset, and **Save zero** keeps it.
- One screen group is always in use, and it decides which screens the tracker follows. Select **Use group** on another group to switch screens.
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
