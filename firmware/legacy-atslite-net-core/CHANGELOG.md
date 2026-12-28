# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- Support link-layer packets of up to 251 bytes (data length extension).
- Transmit at +3 dBm instead of the controller's default power.
- Support Bluetooth's shorter connection intervals, so the dongle can ask for 2.5 ms instead of 7.5 ms.
