# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Added

- Enable Remote control in Settings to select a display and tracker from a phone or laptop on the same private network and start calibration or Zero on the TV.
- Setup links to the release page when a newer Odyssey app is available. Stable builds check Stable releases. Nightly builds check both channels. Offline mode and the full Windows installer skip the check.
- Each marker board on the Accessories page shows its installed firmware version. The update button appears only when the firmware that came with Odyssey is newer.
- The bar at the top of every page shows a mark for each tracker, dongle and accessory: green when connected, gray when ready, blue while connecting, an amber exclamation mark when it needs a firmware update, an app update or a USB cable, and a red cross for an error. Hover a mark for its name, its status and the specific problem, or click it to open its page. When the marks don't fit, the largest kind becomes a single count.

### Fixed

- Load defaults in an ATS Lite1's sensor settings sets gain 3 and a maximum spot area of 500, matching the tracker's firmware, instead of gain 2 and no area limit.
- On wide windows, Setup now shows the display picker beside the tracker controls so you can reach Zero tracker without scrolling past the display diagram.
