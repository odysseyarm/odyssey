# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. Rename `DeviceEventKind.AccelerometerEvent` to `DeviceEventKind.ImuEvent` and the `AccelerometerEvent` record type to `ImuEvent`.
