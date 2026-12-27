# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Fixed

- Stage 2 no longer takes leftover memory contents for a net core update that is still running. A tracker could then restart over and over, without starting the application or appearing over USB, until it lost power.
- When a Bluetooth firmware update failed for good, update mode takes a new application again. Before, it had started the trial of the pending one and refused every write until the next restart.
- A bootloader update over USB keeps the stored boot state. Erasing the page beside it could damage it.
- After an update of the bootloader or the net core was stopped, the next one works without selecting the target again. Before, the tracker took it for an application and refused it.
