# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Stage 2 checks both vector tables but hashes only the selected application on a normal boot. If a trial fails verification, it verifies the confirmed application before rollback. If the confirmed application fails verification, the device enters USB recovery.

### Fixed

- When stage 2 refuses a bootloader or net-core write because stage 1 has not confirmed it yet, it leaves update mode and starts the confirmed application, which confirms stage 2. Before, it stayed in update mode, where nothing could confirm it.
