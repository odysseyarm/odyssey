# Changelog

This file records user-visible changes in each release. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

<!-- next-header -->
## Unreleased - ReleaseDate

This release changes every callback. [What to change in your app](#what-to-change-in-your-app) lists the steps. If your app is a game, `ohc_Session` can replace its callbacks instead.

### Added

- `ohc_Session` is for apps with a loop, such as games. It connects in the background, and again whenever Odyssey Desktop restarts. Call `session_update` once per frame, then read the devices, the screens and where each device is aimed. `session_next_event` gives you each shot with the aim from the moment the trigger broke. There are no callbacks. In C++, `ohc::extras::Session` frees itself. It needs an Odyssey Desktop newer than 0.7.5.
- `client_get_screen_list` gets every calibrated screen with its corners, and `client_subscribe_screen_list` also calls back when a screen is calibrated later. They need an Odyssey Desktop newer than 0.7.5. With an older one they fail with `DESKTOP_TOO_OLD`, so call `client_get_screen_info_by_id` for each screen instead.
- Every failed call says why in an `ohc_Error`: `kind` for your code, the gRPC `code`, and `message` for a log. New kinds tell you when your app can do something about it: `DESKTOP_TOO_OLD`, `DEVICE_GONE`, `DEVICE_NOT_CONNECTED`, `SHARED_EXPOSURE` and `INVALID_ARGUMENT`. The Errors page of the SDK docs says what to do about each.
- `ohc_DeviceGate` has three new values. `NO_USB_PERMISSION` means that a device is plugged in but Linux doesn't let the user open it, and `USB_IN_USE` that another program uses it. An Odyssey Desktop newer than 0.7.5 lists such a device with one of them. Before, it didn't list the device at all. `DONGLE_UPDATE_REQUIRED` means that the dongle that the device uses needs a firmware update, not the device.
- `client_save_zero` and `client_save_shot_lookback` keep a zero and a shot lookback after a restart of Odyssey Desktop.
- `client_close` ends every request and subscription of a client.
- `client_get_accessory_map` and `client_subscribe_accessory_map` read the accessories that the user added. `client_assign_accessory` has one belong to a device or a screen, and `client_forget_accessory` forgets one. Both need an Odyssey Desktop newer than 0.7.5. `client_write_vendor` sends a vendor packet to a device.
- `BATTERY_EVENT` has the battery level of a device.
- `ohc_UserObj` has a `release` function. The SDK calls it exactly once, when it doesn't need your userdata anymore, so that you can free it there. It can be null.

### Changed

- **Breaking:** Rebuild every C and C++ app against this release. From now on, `rt_init` checks this: it takes `OHC_VERSION`, and returns null and prints both versions to standard error when the header and the library are from different minor versions.
- **Breaking:** Callbacks get your pointer as `void *`, and a `const ohc_Error *` that is null when the call worked. `OHC_CLIENT_ERROR_NONE` is gone. Events, screens and lists come as `const` pointers that are valid until the callback returns.
- **Breaking:** Each subscribe call returns an `ohc_Subscription`. End that one subscription with `subscription_free`.
- **Breaking:** `client_start_stream` is now `client_subscribe_events`, like the other subscribe calls.
- **Breaking:** The shot delay is now called the shot lookback, as in Odyssey Desktop. `client_get_shot_delay` is now `client_get_shot_lookback`, and the calls that set, reset and subscribe to it are renamed the same way. They work with older versions of Odyssey Desktop too.
- **Breaking:** `client_zero` takes the sight offset as a pointer. With null, the device keeps the sight offset that the user measured, which needs an Odyssey Desktop newer than 0.7.5. It also takes the `ohc_TrackingEvent` that your app checked the aim with, or null to use where the device is now.
- **Breaking:** The callbacks of `client_zero` and `client_reset_zero` get an `ohc_ZeroOutcome` after the error: `DONE`, or `NO_AIM` when the device can't see a calibrated screen. Before, your app had to wait for the `ZERO_RESULT` event, which still arrives. Odyssey Desktop 0.7.5 and earlier only send the event, and the outcome is `UNKNOWN` with them.
- **Breaking:** `ohc_Device` has no `auto_transport` anymore. It was true for every tracker that Odyssey Desktop can use, because each one picks between USB and Bluetooth on its own. `transport` still says which one it uses.
- **Breaking:** In CMake, `find_package(odyssey_hub_client 0.2)` only accepts a 0.2 release. Before, it accepted every later 0.x release, although those can change functions and structs.
- A request that fails because Odyssey Desktop closed gets `CONNECT_FAILURE`. Before, it got `RPC_FAILURE`, like every other failure.

### Removed

- **Breaking:** `client_stop_stream` is gone, because it ended every subscription of a client at once. Use `subscription_free` for one, or `client_close` for all.

### What to change in your app

1. Pass `OHC_VERSION` to `rt_init`, and stop if it returns null.
2. Add the `release` function to each `ohc_UserObj`, or `NULL`: `(struct ohc_UserObj){state, NULL}`.
3. Change the start of every callback. The first argument is what you put in `ptr`:

   ```c
   /* Before */
   static void on_event(struct ohc_UserObj userdata, enum ohc_ClientError error, struct ohc_Event event) {
       struct State *state = (struct State *)userdata.ptr;
       if (error != OHC_CLIENT_ERROR_NONE) {
           return;
       }

   /* Now */
   static void on_event(void *userdata, const struct ohc_Error *error, const struct ohc_Event *event) {
       struct State *state = userdata;
       if (error != NULL) {
           fprintf(stderr, "%s\n", error->message);
           return;
       }
   ```

4. Read events and screens through the pointer, `event->tag` instead of `event.tag`. Copy what you need after the callback returns.
5. Rename `client_start_stream` to `client_subscribe_events`. Keep the `ohc_Subscription` that each subscribe call returns, and pass it to `subscription_free` where you called `client_stop_stream`. Its callback still gets a last call, with `STREAM_END`.
6. In calls of `client_zero`, pass a pointer to the sight offset, and null for the tracking event. Add the `outcome` argument to the callbacks of `client_zero` and `client_reset_zero`.
7. In the names of calls, replace `shot_delay` with `shot_lookback`.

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
