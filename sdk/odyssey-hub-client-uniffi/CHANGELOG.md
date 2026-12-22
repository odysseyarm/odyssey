# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Added

- `Transport`, `EventsTransport`, `AccessoryType`, and `AccessoryRadio` have an `Unknown` value for one added in a later version of Odyssey Desktop. Before, one such device or accessory made the whole list fail. A firmware version the SDK cannot read is also reported as unknown instead of failing the list.
- You can pass an accessory with an `Unknown` type or radio back to `update_accessory_info_map`. Odyssey Desktop keeps the saved type and radio and applies your other changes.

### Changed

- `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. Rename `DeviceEventKind.AccelerometerEvent` to `DeviceEventKind.ImuEvent` and the `AccelerometerEvent` record type to `ImuEvent`.
