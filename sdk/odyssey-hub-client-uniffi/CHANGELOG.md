# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

### Changed

- **Breaking:** The shot delay is now called the shot lookback, as in Odyssey Desktop. In the names of calls, replace `shot_delay` with `shot_lookback`, or `ShotDelay` with `ShotLookback` in C#. For example, `get_shot_delay` is now `get_shot_lookback`. `ShotDelayStream` is now `ShotLookbackStream`. They work with older versions of Odyssey Desktop too.

## 0.5.0 - 2026-12-29

### Added

- `Session` is for apps with a loop, such as games. It connects in the background, and again whenever Odyssey Desktop restarts. Call `update` (`Update` in C#) once per frame, then read the devices, the screens and where each device is aimed. `next_event` (`NextEvent` in C#) gives you each shot with the aim from the moment the trigger broke. It needs an Odyssey Desktop newer than 0.7.5.
- `get_screen_list` (`GetScreenList` in C#) returns every calibrated screen with its corners, and `subscribe_screen_list` (`SubscribeScreenList` in C#) also tells your app when a screen is calibrated later. They need an Odyssey Desktop newer than 0.7.5. With an older one the calls fail, so call `get_screen_info_by_id` for each screen instead.
- `DeviceGate` has three new values. `NO_USB_PERMISSION` (`NoUsbPermission` in C#) means that a device is plugged in but Linux doesn't let the user open it, and `USB_IN_USE` (`UsbInUse` in C#) that another program uses it. An Odyssey Desktop newer than 0.7.5 lists such a device with one of them. Before, it didn't list the device at all. `DONGLE_UPDATE_REQUIRED` (`DongleUpdateRequired` in C#) means that the dongle that the device uses needs a firmware update, not the device.
- `RpcFailure` has `reason` (`Reason` in C#), which returns a `FailureReason` when your app can do something about the failure: `DesktopNotRunning`, `DesktopTooOld`, `DeviceGone`, `DeviceNotConnected` or `SharedExposure`. Before, your app had to know that gRPC status 12 means that Odyssey Desktop is too old, and the others only had a text. The Errors page of the SDK docs says what to do about each.
- `zero`, `save_zero` and `reset_zero` (`Zero`, `SaveZero` and `ResetZero` in C#) return a `ZeroOutcome`: `Done`, `NoAim` when the device can't see a calibrated screen, or `NotSaved` with the reason. Before, they returned nothing, and your app had to wait for the `ZeroResult` or `SaveZeroResult` event. The events still arrive. Odyssey Desktop 0.7.5 and earlier only send the event, and the calls return `Unknown` with them.
- `zero` (`Zero` in C#) can take the tracking event your app aimed with, also when it sets a sight offset.
- `assign_accessory` (`AssignAccessory` in C#) has an accessory belong to a device or a screen, and `forget_accessory` (`ForgetAccessory` in C#) forgets one. They need an Odyssey Desktop newer than 0.7.5.

### Changed

- **Breaking:** `Device` has no `auto_transport` anymore. It was true for every tracker that Odyssey Desktop can use, because each one picks between USB and Bluetooth on its own. `transport` still says which one it uses.
- **Breaking:** `rezero` (`Rezero` in C#) is gone, because `zero` (`Zero` in C#) does both now. Call `zero` with `None` (`null` in C#) as `translation` to keep the sight offset, and pass your tracking event last. As before, this needs an Odyssey Desktop newer than 0.7.5.

### Deprecated

- `update_accessory_info_map` (`UpdateAccessoryInfoMap` in C#) replaces every accessory at once, so it can undo a change that the user makes at the same time. Call `assign_accessory` or `forget_accessory` instead.

### Fixed

- `TrackingHistory.get_closest` (`GetClosest` in C#) returns the right tracking event when a device's clock wraps around to 0, about every 71 minutes. Before, a shot just after that could get an event from seconds earlier. For a shot from an accessory, start from the latest tracking event's timestamp, as the shots guide shows. The accessory's own `0xFFFFFFFF` no longer finds the newest event.
- On Windows, `connect` (`Connect` in C#) fails after a few seconds when Odyssey Desktop is running but frozen. Before, it could wait forever.
- In C#, you can dispose a `Client` more than once, and calls on a disposed client fail with `NotConnected`. Before, both threw `ObjectDisposedException`, and a subscription started after `Dispose` ended without an error.

## 0.4.2 - 2026-12-22

### Added

- `save_zero` (`SaveZero` in C#) saves a device's zero so that it survives restarts. The outcome arrives as a `SaveZeroResult` event.
- `rezero` (`Rezero` in C#) zeroes a device without replacing its sight offset, and can take the tracking event your app aimed with. It needs an Odyssey Desktop newer than 0.7.5 and has no compatibility promise. A hub without it fails the call with gRPC status 12 (`UNIMPLEMENTED`), so call `zero` instead.

## 0.4.1 - 2026-12-22

### Added

- `TrackingEvent` has `aim_pose`, which is where the zeroed sight line starts and which way it points. Use it to place a virtual gun, start a tracer, or cast a ray. `pose` still describes the tracker itself. With a version of Odyssey Desktop that doesn't send `aim_pose`, it is the same as `pose`.

### Changed

- **Breaking:** Code that creates a `TrackingEvent` must pass `aim_pose`. Code that only reads events needs no change.

## 0.4.0 - 2026-12-22

Python names are in snake case and C# names in Pascal case, such as `netcore_version` and `NetcoreVersion`.

### Added

- `Device` reports the full firmware version in `firmware_version_string`, the Bluetooth controller version in `netcore_version`, and the bootloader version in `bootloader_version`.
- `Device` has `gate`, which says why the hub limits a device, such as firmware that needs an update. Treat `Unknown` as a sign that your app needs a newer SDK.
- `AccessoryType` includes `MarkerControlBoard`. `AccessoryInfo` has `screen_id`, the screen a marker board lights, and `radio`, the Bluetooth radio the accessory connects through. Both are optional.
- `Transport`, `EventsTransport`, `AccessoryType`, and `AccessoryRadio` have an `Unknown` value for one added in a later version of Odyssey Desktop. Before, one such device or accessory made the whole list fail. A firmware version the SDK cannot read is also reported as unknown instead of failing the list.
- You can pass an accessory with an `Unknown` type or radio back to `update_accessory_info_map`. Odyssey Desktop keeps the saved type and radio and applies your other changes.

### Changed

- **Breaking:** `Device` has separate fields in place of the `capabilities` bits. Read `control`, `events_connected`, `dfu`, `netcore_known`, and `auto_transport`. Odyssey Desktop 0.7.5 and earlier do not send `control`, `dfu`, `netcore_known`, or `auto_transport`, so with those versions they stay false or `None`.
- **Breaking:** In C#, `Device.FirmwareVersion` is a `uint[]` instead of a `ushort[]`.
- **Breaking:** `AccelerometerEvent` is now `ImuEvent`, because it carries gyro and euler angles as well as acceleration. In C#, rename `DeviceEventKind.AccelerometerEvent` to `DeviceEventKind.ImuEvent`. In Python, rename `DeviceEventKind.ACCELEROMETER_EVENT` to `DeviceEventKind.IMU_EVENT` and `is_accelerometer_event()` to `is_imu_event()`. Rename the `AccelerometerEvent` record type to `ImuEvent` in both.
- **Breaking:** The `CapabilitiesChanged` event is now `StateChanged`. In Python, rename `DeviceEventKind.CAPABILITIES_CHANGED` to `DeviceEventKind.STATE_CHANGED` and `is_capabilities_changed()` to `is_state_changed()`.

### Removed

- **Breaking:** `PacketEvent`, `PacketData`, and `VendorEventPacketData` are gone, because the hub no longer forwards raw packets.

### Fixed

- Reading or subscribing to the accessory map works when a marker control board is set up in Odyssey Desktop. Before, one marker control board made the whole map fail with an error.
