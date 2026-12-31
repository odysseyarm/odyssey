# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Added

- Smart shot detection, which is experimental. It is off until you choose **Smart** as the **Shot detection mode** in the Odyssey app, in the tracker's details. While it is on, the tracker doesn't use the impact threshold and the shot detection delay.

### Changed

- The tracker sends every sample of its motion sensor to the app, 1000 a second, instead of 100 averages a second. This firmware needs the Odyssey app that it comes with, or a newer one.
- Each camera frame tells the app when it was taken, so the aim trails less while you move the tracker.
- Each camera frame goes to the app together with the motion up to it, so the app can use the frame at once. It also takes less radio time. Motion no longer has a report rate to set.
- When Bluetooth cannot keep up, the tracker drops its oldest camera frames and motion instead of the newest, so the aim catches up sooner. It no longer drops a shot for them.
- The tracker's Bluetooth radio transmits at its full power (+3 dBm), for more range.
- The status light turns green instead of red while USB is connected and the battery charger reports a full charge, also while the tracker is off.
- A tracker that is off turns on when you plug it into a computer. At a charger it stays off, and so does one that you turned off with the cable in.
- Units with an ICM-42688-P motion sensor (WHO_AM_I 0x47) now start, as units with the -V (0xDB) already did.
- A 304 ms press of the power button turns the tracker off, instead of 500 ms. Turning it on takes the same press with or without USB connected.
- The tracker turns itself off when its battery stays below 3.1 V for 5 seconds without USB power. The light blinks red quickly first.
- The tracker turns itself off when nobody has used it for 15 minutes and it has no USB power: when Odyssey is closed, the computer is asleep, or the tracker lies still while Odyssey is open. The light blinks red quickly first. Press the button to turn it back on.
- USB diagnostics show `[ready]` once the tracker has started everything it needs.
- After a crash, USB diagnostics in Odyssey show the addresses of the code that crashed, so support can find the cause.
- After a shot, the tracker ignores more shots for 25 ms instead of 100 ms, so fast follow-up shots count. A tracker that already has saved settings keeps its own time until you change it or load the defaults.
- The tracker and its dongle talk every 2.5 ms instead of every 7.5 ms, so the aim follows sooner. The tracker and the dongle both need this version or later.

### Fixed

- You can charge the tracker from a computer while you play on another one over Bluetooth. Before, the aim stopped as soon as the cable was in. Now the cable takes over only when an app on that computer uses the tracker.
- A tracker that is connected to two computers, one with a cable and one over Bluetooth, goes on over Bluetooth when you unplug the cable. Before, it could stay silent, because an app on the first computer had stopped the reports for both.
- Holding the power button too long while turning the tracker on no longer turns it straight back off.
- The tracker charges at full speed again after its USB cable is unplugged and plugged back in. Before, it took at most 100 mA from an ordinary USB port until it was restarted.
- A renamed tracker shows its new name the next time it advertises over Bluetooth, such as when you pair it. Before, it kept the old name until it restarted.
- The tracker charges at full speed after a restart or an update while the charger is connected. Before, it took at most 100 mA until you plugged the cable in again.
- The status light stays on when it changes from blinking to a solid color. Before, it could go dark.
- The tracker no longer loses a motion sample that arrives while it reads the others.
- The tracker leaves out motion samples that its sensor marks as invalid. Before, one could look like a hard shock and count as a shot.
- A tracker that was never calibrated tells the app about its own two cameras. Before, it gave the single camera of an ATS Lite1.
- The tracker answers that it is busy when it can't take another pairing request yet. Before, it said that it doesn't support pairing.
- The light keeps blinking red while the tracker turns off. Before, it could go back to the battery level if Bluetooth connected or disconnected in that second.
- If turning off fails, the tracker keeps working and you can press the button again. Before, it froze for up to a minute and then restarted.
- When Bluetooth breaks off while the tracker is disconnecting, it answers again right away. Before, it could stay silent for six seconds, and the app asked for a USB cable.
- The tracker no longer sends camera and motion data to an app that has just connected and didn't ask for it.
- Pairing a tracker again with a dongle that still knows it works. Before, the tracker did not notice that the dongle was back, and dropped the connection when the time to pair ran out.
- After the computer sleeps and wakes up, the tracker goes on where it was. Before, it could stay silent and refuse every command until you plugged it in again.
- A tracker whose motion sensor is broken still starts, so you can update it, read its USB diagnostics and turn it off. Before, it restarted endlessly and never showed up on USB.
- The battery level uses the current that the tracker measures at that moment. Before, the tracker read the result too early and could use the one before.
