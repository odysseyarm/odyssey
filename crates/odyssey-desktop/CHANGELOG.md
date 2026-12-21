# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Tracker settings show the exposure and gain your ATS Lite1 is using now. The editable fields show the values you set if the firmware supports them. Otherwise, they start with the live readings. Select **Use current values** to copy both readings into the fields. Then select **Try without saving** or **Save tracker settings**.
- On Windows, closing the Odyssey window removes it from the taskbar. Odyssey keeps your trackers connected. The first time you close the window, a Windows notification explains how to open Odyssey or quit from its system tray icon.
- On Linux and macOS, closing the Odyssey window closes it while Odyssey keeps running in the system tray and your trackers stay connected. Select Open on the tray icon to bring the window back on Setup. On macOS, clicking Odyssey in the Dock also brings it back. Without a system tray, closing the window quits Odyssey. If an automatic calibration has progress you haven't saved, closing asks whether to leave it first, and while it saves, the window closes once the save finishes.
- When you select Identify, the display number and label use the same font as Setup.
- Zero tracker zeroes on each shot while Keep zeroing on each shot is checked: aim at the center of the target and fire as often as you need, then select Save zero. Uncheck the box to fire without changing the zero. It is checked each time Zero tracker opens and is not saved. The Z key still zeroes without a shot. Zero on next shot is no longer under Advanced settings.

### Added

- Manual screen calibration places the markers at the saved calibration's positions when the slot has one, so freeform needs no moving.
- Manual screen calibration asks how far outside the display edge the markers sit, for markers taped to the bezel. Empty means on the edge.
- When a manual calibration fit lands somewhere impossible, Desktop retries it with the markers held near the positions the display shows, which keeps a shift of all six markers from trading against the sight line's angle.
- When you change the brightness during a manual calibration and it differs from what the marker power's screen group has saved, the result page shows both and offers to use the new brightness for that group. Nothing changes unless you check it, and it is saved together with the calibration.
- Manual screen calibration holds the sight offset fixed while it fits the markers and the sight angle. Choose a mount preset or enter your measurements in millimeters. If the tracker has a saved offset, Desktop fills in the measured fields.
- Tracker settings on the Devices page have an Auto exposure checkbox, marked Experimental, for trackers that support it. It is off unless you turn it on. Turning it on stops an active screen group from fixing the exposure.
- Manual calibration shows what the tracker sees on the target screen: a small frame with a dot for each bright spot while six markers aren't in view, and a sentence that says how many markers are in view and how to move so all six fit, such as stepping back or aiming a little left. It also names extra bright spots from lamps and windows.
- Calibration asks how your markers are wired. Choose **Two wires connected** for low power or **Third wire connected** for high power. Desktop suggests low power for a TV or monitor and high power for a projector. Earlier calibrations remain low power until you recalibrate.
- In **Setup → Screen groups**, choose which group to track. All screens in the group use the same marker power and share one exposure and gain, so the tracker doesn't change camera settings as you aim between them. Point at each screen from where you play to check that the tracker sees its markers. To play on screens with different marker power, switch groups in Setup first.
- Desktop shows the name you gave each tracker. If you haven't named it, look for its model and the last four digits of its address. Open device details to see the full address.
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

- Setup and the manual calibration page mark manual calibration as experimental and low accuracy.
- Calibration history shows for every calibrated screen, and a manual calibration keeps the calibration it replaces there, so you can restore it. The history says Recalibrated for those entries.
- Manual calibration names each target by where its dot is, for example Left edge or Top right corner, and says No tilt instead of Keep level. Before, it described where to hold the tracker, which contradicted the dot.
- Setup > Screen groups and the tracker settings on the Devices page have Dimmer and Brighter buttons beside the exposure and gain. They step both values along the same brightness scale as manual calibration. Empty fields start from 4000 µs and gain 4.
- Tracker settings no longer read the exposure every half second, which paused the tracker's data and made Zero tracker stutter. Select **Refresh reading** to read it again. Tracker settings close when you click outside them. The exposure and gain error now says to change them under Setup > Screen groups while a group is in use.
- Manual calibration lets you change the tracker's brightness while you aim. Select the Up and Down keys on the target screen to step through one brightness scale that raises exposure first and then gain, and the target shows the exposure and gain behind it. Odyssey gives the tracker its own settings back when the calibration ends or you cancel it. Trackers without fixed exposure support show no brightness control.
- Manual calibration accepts very loose aims and grades the result as Good, Acceptable, Poor or Very poor from how well the six markers fit one pose, how well the aims share one sight line, and how far the three check aims land from their targets. Every grade can be saved. Very poor means the result will probably aim far off, as it does when the aims are eyeballed. A fit is refused only when it is far worse than that, for example a check about 250 mm off.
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
