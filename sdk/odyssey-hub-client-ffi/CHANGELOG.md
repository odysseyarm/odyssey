# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. Rename `DeviceEventKind::AccelerometerEvent` to `DeviceEventKind::ImuEvent`, `OHC_DEVICE_EVENT_KIND_ACCELEROMETER_EVENT` to `OHC_DEVICE_EVENT_KIND_IMU_EVENT`, `ohc_AccelerometerEvent` to `ohc_ImuEvent`, and the `accelerometer_event` union member to `imu_event`.
