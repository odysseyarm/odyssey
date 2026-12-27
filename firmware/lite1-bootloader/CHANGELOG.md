# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Stage 2 checks both vector tables but hashes only the selected application on a normal boot. If a trial fails verification, it verifies the confirmed application before rollback. If the confirmed application fails verification, the device enters USB recovery.

### Fixed

- When stage 2 refuses a bootloader or net-core write because stage 1 has not confirmed it yet, it leaves update mode and starts the confirmed application, which confirms stage 2. Before, it stayed in update mode, where nothing could confirm it.
- Stage 2 no longer takes leftover memory contents for a net core update that is still running. A tracker could then restart over and over, without starting the application or appearing over USB, until it lost power.
- When a Bluetooth firmware update failed for good, update mode takes a new application again. Before, it had started the trial of the pending one and refused every write until the next restart.
- After an update of the bootloader or the net core was stopped, the next one works without selecting the target again. Before, the tracker took it for an application and refused it.
