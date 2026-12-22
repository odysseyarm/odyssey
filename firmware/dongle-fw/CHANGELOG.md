# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Fixed

- The dongle reports an accessory as disconnected only once the Bluetooth link has closed. Before, connecting to the same accessory again right away could fail.
