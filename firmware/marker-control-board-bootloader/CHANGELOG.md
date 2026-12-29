# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- The status LED blinks white in USB DFU mode.

### Fixed

- A board whose USB update was interrupted runs its old firmware again once you unplug it and plug it back in. Before, it stayed in update mode, with the markers off, until an update was finished.
- A USB update that follows one stopped in its first block is written correctly. Before, its first 4 KB were mixed with the old ones, and the board didn't start the new firmware.
