# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Added

- `client_get_screen_list` gets every calibrated screen with its corners, and `client_subscribe_screen_list` also calls back when a screen is calibrated later. They need an Odyssey Desktop newer than 0.7.5. With an older one they fail with `DESKTOP_TOO_OLD`, so call `client_get_screen_info_by_id` for each screen instead.
- `ohc_DeviceGate` has two new values. `NO_USB_PERMISSION` means that a device is plugged in but Linux doesn't let the user open it, and `USB_IN_USE` that another program uses it. An Odyssey Desktop newer than 0.7.5 lists such a device with one of them. Before, it didn't list the device at all.
- `ohc_ClientError` says why a request failed when your app can do something about it: `DESKTOP_TOO_OLD`, `DEVICE_GONE`, `DEVICE_NOT_CONNECTED` or `SHARED_EXPOSURE`. The Errors page of the SDK docs says what to do about each.

### Changed

- A request that fails because Odyssey Desktop closed gets `CONNECT_FAILURE`. Before, it got `RPC_FAILURE`, like every other failure.
- **Breaking:** The callbacks of `client_zero` and `client_reset_zero` get an `ohc_ZeroOutcome` after the error: `DONE`, or `NO_AIM` when the device can't see a calibrated screen. Before, your app had to wait for the `ZERO_RESULT` event, which still arrives. Odyssey Desktop 0.7.5 and earlier only send the event, and the outcome is `UNKNOWN` with them.

### Fixed

- `tracking_history_get_closest` returns the right tracking event when a device's clock wraps around to 0, about every 71 minutes. Before, a shot just after that could get an event from seconds earlier. For a shot from an accessory, start from the latest tracking event's timestamp, as the shots guide shows. The accessory's own `0xFFFFFFFF` no longer finds the newest event.
- On Windows, `client_connect` fails after a few seconds when Odyssey Desktop is running but frozen. Before, it could wait forever.
- The C and C++ samples build again. The C sample used names from before the first release, and both looked for the library in the wrong folder. They now use the installed SDK, like your own project does.
- After you install the SDK with CMake, `find_package` always links the kind of library you installed, shared or static. Before, it followed `BUILD_SHARED_LIBS` in your project, and the build failed with a missing `libohc` file when that didn't match.
- On Linux, an app that links the shared library starts on other computers. Before, CMake wrote the full path of `libohc` on your computer into the app.

## 0.1.3 - 2026-12-22

### Added

- `ohc_TrackingEvent` has `aim_pose`, which is where the zeroed sight line starts and which way it points. Use it to place a virtual gun, start a tracer, or cast a ray. `pose` still describes the tracker itself. With a version of Odyssey Desktop that doesn't send `aim_pose`, it is the same as `pose`.

### Changed

- **Breaking:** Rebuild every C and C++ app against this release. The layout of `ohc_TrackingEvent` changed.

## 0.1.2 - 2026-12-22

### Added

- `ohc_Device` reports the full firmware version in `firmware_identity`, the Bluetooth controller version in `netcore_version`, and the bootloader version in `bootloader_version`. Each is an `ohc_FirmwareVersion` with the version numbers, the release channel, and the build date and commit.
- `ohc_Device` has `gate`, which says why the hub limits a device, such as firmware that needs an update. Treat a value you do not recognize as a sign that your app needs a newer SDK.
- `ohc_Transport` and `ohc_EventsTransport` have an `UNKNOWN` value for a transport added in a later version of Odyssey Desktop. Before, one such device made the whole device list fail and its events never arrived. A firmware version the SDK cannot read is also reported as unknown instead of failing the list.

### Changed

- **Breaking:** Rebuild every C and C++ app against this release. The layouts of `ohc_Device` and the event types changed.
- **Breaking:** `ohc_Device` has separate fields in place of `capabilities` and `ohc_DeviceCapabilities`. Read `control`, `events_connected`, `dfu`, `netcore_known`, and `auto_transport`. Odyssey Desktop 0.7.5 and earlier do not send `control`, `dfu`, `netcore_known`, or `auto_transport`, so with those versions they stay `false` or `OHC_DFU_MODE_NONE`.
- **Breaking:** `firmware_version` in `ohc_Device` holds `uint32_t` values instead of `uint16_t`.
- **Breaking:** `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. Rename `DeviceEventKind::AccelerometerEvent` to `DeviceEventKind::ImuEvent`, `OHC_DEVICE_EVENT_KIND_ACCELEROMETER_EVENT` to `OHC_DEVICE_EVENT_KIND_IMU_EVENT`, `ohc_AccelerometerEvent` to `ohc_ImuEvent`, and the `accelerometer_event` union member to `imu_event`.
- **Breaking:** The `CapabilitiesChanged` event is now `StateChanged`. Rename `OHC_DEVICE_EVENT_KIND_CAPABILITIES_CHANGED` to `OHC_DEVICE_EVENT_KIND_STATE_CHANGED`, and `CAPABILITIES_CHANGED` to `STATE_CHANGED` in C++.

### Removed

- **Breaking:** `netcore_release` is gone from `ohc_Device`. Read `netcore_version`, where release `N` is `0.0.N`.
- **Breaking:** `ohc_PacketEvent`, `ohc_PacketData`, `ohc_VendorEventPacketData`, and the packet event kind are gone, because the hub no longer forwards raw packets.

### Fixed

- `client_stop_stream` also stops subscriptions started with `client_subscribe_device_list` and `client_subscribe_shot_delay`. Before, it stopped only the event stream.
