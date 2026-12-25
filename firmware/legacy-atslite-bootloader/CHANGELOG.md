# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Fixed

- Stage 2 no longer takes leftover memory contents for a net core update that is still running. A tracker could then restart over and over, without starting the application or appearing over USB, until it lost power.
