<!-- order: 4 -->
<!-- description: Every event Odyssey Desktop sends to your app, field by field. -->

# Tracking events

After connecting, your app subscribes to one stream of events from the hub.
Each event says which device it is about and what happened.

## Tracking event

Sent continuously, many times a second, for each device that can see a
calibrated screen.

| Field | Type | Meaning |
|---|---|---|
| `aimpoint` | 2D vector | Where the device is aimed, as a fraction of the screen: `(0, 0)` is the top-left corner, `(1, 1)` the bottom-right. See [the aimpoint](./coordinate-systems.md#2d-the-aimpoint). |
| `distance` | meters | How far the device is from the screen, along its line of sight. |
| `pose` | 3×3 rotation, 3D translation | Where the tracker is in front of the screen and which way it points. See [the 3D frame](./coordinate-systems.md#3d-right-handed-y-up). |
| `aim_pose` | 3×3 rotation, 3D translation | Where the zeroed sight line starts and which way it points, in the same frame as `pose`. See [Aim pose](./coordinate-systems.md#aim-pose). |
| `screen_id` | integer, 0 to 5 | Which calibrated screen `aimpoint`, `pose`, and `aim_pose` refer to. |
| `timestamp` | microseconds | The device's clock for this update. See [Timestamps](#timestamps). |

> [!NOTE]
> The aimpoint can be below 0 or above 1: that means the device is aimed past
> an edge of the screen. Clamp or ignore those values as your app needs.

A few more details:

- Tracking events pause while a device points away from the screen. Odyssey
  Desktop 0.7.5 and earlier could still send some, with a `distance` of 0 or
  less. Treat those as "no aim".
- A device's [zero](./zeroing.md) changes `aimpoint`, `distance`, and
  `aim_pose`. It does not change `pose`, which always describes the tracker
  itself.
- With more than one screen, when a device is aimed well past the left or right
  edge of the current screen, the hub looks for it on the other screens.
  Tracking events pause briefly, and `screen_id` may change.

## Impact event

Sent when a device detects a shot by its recoil, or when an accessory such as a
Bluetooth magazine reports one.

| Field | Type | Meaning |
|---|---|---|
| `timestamp` | microseconds | The device's clock when the shot was detected. `0xFFFFFFFF` means the shot came from an accessory, which has no device clock. |

The impact arrives a moment after the trigger breaks, and the device may have
moved since. [Scoring shots](./shots.md) shows how to find where it was aimed.

## Other events

| Event | Meaning |
|---|---|
| `ZeroResult(bool)` | Reply to a request to [zero](./zeroing.md) a device, reset its zero, or clear it: whether it worked. |
| `SaveZeroResult(bool)` | Reply to a request to save a zero: whether it was saved. |
| `ImuEvent` | Raw motion: `accel` in m/s² and `gyro`, in the device's sensor axes, and the device `timestamp`. `euler_angles` is not filled in. |
| `BatteryEvent` | `percent` charged, and whether it is `charging`. |
| `StateChanged` | A snapshot of the tracker's state after a change, such as losing or regaining its tracking connection. Replace any cached state with this snapshot. |

## Timestamps

Device timestamps are microseconds on the device's own clock: not wall-clock
time, and not comparable between devices. They are 32-bit, so they wrap around
to 0 about every 71 minutes; compare them modulo 2³².

> [!WARNING]
> Some tracking events currently have `timestamp` 0. Skip them when you look
> events up by time.

## Screens

`get_screen_list()` returns every calibrated screen with its `id` and its four
corners in meters: `tl`, `tr`, `bl`, and `br` (in C, `bounds[0]` to `bounds[3]`
in that order). A screen that isn't in the list isn't calibrated. The corners
come from the screen calibration, whose y axis points **down**; see
[Screen corners](./coordinate-systems.md#screen-corners) before using them with
a pose.

`subscribe_screen_list()` gives you the same list at once, and again after every
calibration, so your app notices when someone calibrates a screen while it runs.

Both need an Odyssey Desktop newer than 0.7.5. An older one fails the call with
gRPC status 12 (`UNIMPLEMENTED`). It has `get_screen_info_by_id(id)`, which
returns one screen, or an error if that screen isn't calibrated.

## Marker illumination

Subscribing to events also asks the hub to turn on the screen markers. This
request is called demand, and each active subscription holds it for its
screens. `subscribe_events()` requests demand for all six screens, so clients
can track across screens without changing their calls. Only registered
marker boards assigned to those screens receive demand. Unassigned boards stay
off.

In Rust, `subscribe_events_for_screen(screen_id)` requests demand for one screen
(`0..=5`), and `subscribe_events_passive()` receives events without requesting
demand. These methods change only demand. They don't filter events: every event
type and screen ID still arrives, so filter the payloads yourself if you need
to. Odyssey Desktop uses a passive stream in the background and a stream for
one screen while zeroing.

Demand starts before the first tracking event arrives and lasts as long as the
returned stream. Dropping the last active stream for a screen removes that
screen's demand, but another client's stream can keep it on. The hub renews the
firmware's six-second lease every two seconds. A disconnect or an expired lease
turns off outputs in Auto mode. A board's manual On mode overrides automatic
demand.
