# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Added

- `ohc_Transport` and `ohc_EventsTransport` have an `UNKNOWN` value for a transport added in a later version of Odyssey Desktop. Before, one such device made the whole device list fail and its events never arrived. A firmware version the SDK cannot read is also reported as unknown instead of failing the list.

### Changed

- `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. Rename `DeviceEventKind::AccelerometerEvent` to `DeviceEventKind::ImuEvent`, `OHC_DEVICE_EVENT_KIND_ACCELEROMETER_EVENT` to `OHC_DEVICE_EVENT_KIND_IMU_EVENT`, `ohc_AccelerometerEvent` to `ohc_ImuEvent`, and the `accelerometer_event` union member to `imu_event`.
