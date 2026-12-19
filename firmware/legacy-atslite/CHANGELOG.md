# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- The status light turns green instead of red while USB is connected and the battery charger reports a full charge.
- The IMU report rate is a setting of its own, apart from the accelerometer calibration. It resets to the default of 100 Hz after this update.
- Units with an ICM-42688-P motion sensor (WHO_AM_I 0x47) now start, as units with the -V (0xDB) already did.
