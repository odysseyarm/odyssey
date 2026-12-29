<!-- order: 6 -->
<!-- description: Line up each device's aimpoint with its sights. -->

# Zeroing

The Odyssey tracker sits below or beside the bore, and it is never exactly
parallel to it. **Zeroing** measures that difference once, so that a device's
[aimpoint](./coordinate-systems.md#2d-the-aimpoint) is where its sights point.
This corrects every aimpoint, and with it the live aim as well as shots.

![Side view. The Odyssey tracker sits below the bore and its line of sight is not parallel to it, so before zeroing, the aimpoint misses the target. Zeroing records the offset from the tracker to the sight line and the angle that makes that line pass through the target.](./images/zeroing.svg)

When a device is zeroed, the hub stores two values for it:

- An offset: where the sight line starts, relative to the tracker.
- An angle: the rotation that makes the sight line pass through the target.

From then on, that device's `aimpoint`, `distance`, and
[`aim_pose`](./coordinate-systems.md#aim-pose) follow the sight line. Its `pose`
does not change: it always describes the tracker.

A zero belongs to the device, not to an app. Once saved, it applies to every
app and survives restarts.

## Zeroing in Odyssey Desktop

Most users zero in Odyssey Desktop:

<!-- steps -->
1. Select **Zero tracker**.
2. Use a stable shooting position. Aim at the center of the target and press
   **Z**.
3. Aim at the center again. If the orange cross is on the center, select
   **Save zero**. If not, press **Z** again.
<!-- /steps -->

To zero by firing, select **Next shot**, then fire at the center. With **Every
shot**, each shot zeroes again until you save, select it again or leave the page.

If your app leaves zeroing to Odyssey Desktop, it needs no zeroing code.

## Zeroing from your app

With a [session](./quickstart.md#what-a-session-has), call `zero` with the point
that the device is aimed at. It keeps the sight offset. A `Client` has more
calls:

| Call | Effect |
|---|---|
| `zero(device, translation, target, tracking_event)` | Zero `device` against `target`. |
| `save_zero(device)` | Save the device's zero so that it survives restarts. |
| `reset_zero(device)` | Undo any zero set since the last save: restore the device's saved zero, or remove its zero if none is saved. |

- `target` is the point being aimed at, in aimpoint coordinates:
  `(0.5, 0.5)` is the center of the screen.
- `translation` is where the sight line starts relative to the tracker, in
  meters, in the tracker's own sensor axes. These are not the pose's axes:

  | Axis | Direction on the device |
  |---|---|
  | +X | right |
  | +Y | **down** |
  | +Z | **forward**, along the bore |

  For example, a bore 6.35 cm above the tracker is `(0, -0.0635, 0)`. That is
  Odyssey Desktop's default, for a tracker on a handgun's Picatinny rail. Users
  can choose or measure another offset there. Without a `translation`, the
  device [keeps the offset it has](#keep-the-sight-offset). If the offset
  doesn't matter for your setup, pass `(0, 0, 0)`.
- `tracking_event` is the event your app checked the aim with, so that the hub
  zeroes on that exact pose. Without one, the hub uses the device's current
  tracking.

Each call returns a `ZeroOutcome` once the hub has made the change:

| Outcome | Meaning |
|---|---|
| `Done` | It worked. |
| `NoAim` | The device can't see the markers of a calibrated screen, so it kept the zero it had. Ask the user to aim at the screen and try again. |
| `NotSaved` | The zero couldn't be saved, for the reason in `problem`. It stays in use until Odyssey Desktop closes. |
| `Unknown` | Odyssey Desktop didn't say. Versions up to 0.7.5 take the request and only send the event below. |

Every connected app also gets the outcome as a `ZeroResult` or `SaveZeroResult`
[event](./tracking.md#other-events), without the reason.

<!-- tabs: lang -->

**C#**

```csharp
// Zero against the center of the screen, with Odyssey Desktop's offset.
var outcome = await client.Zero(
    device,
    new Ohc.uniffi.Vector3f32(0f, -0.0635f, 0f),
    new Ohc.uniffi.Vector2f32(0.5f, 0.5f));
if (outcome is Ohc.uniffi.ZeroOutcome.NoAim)
{
    Console.WriteLine("Aim at the screen, then zero again");
}
```

**Python**

```python
# Zero against the center of the screen, with Odyssey Desktop's offset.
outcome = await client.zero(device, ohc.Vector3f32(x=0.0, y=-0.0635, z=0.0), ohc.Vector2f32(x=0.5, y=0.5))
if outcome.is_no_aim():
    print("Aim at the screen, then zero again")
```

**C**

```c
static void on_zeroed(void *userdata, const struct ohc_Error *error, enum ohc_ZeroOutcome outcome) {
    (void)userdata;
    if (error != NULL) {
        printf("Could not zero: %s\n", error->message);
    } else if (outcome == OHC_ZERO_OUTCOME_NO_AIM) {
        puts("Aim at the screen, then zero again");
    }
}

/* Zero against the center of the screen, with Odyssey Desktop's offset. */
client_zero(handle, client, (struct ohc_UserObj){NULL, NULL}, device,
            &(struct ohc_Vector3f32){0.0f, -0.0635f, 0.0f},
            (struct ohc_Vector2f32){0.5f, 0.5f},
            NULL, on_zeroed);
```

**C++**

```cpp
// Zero against the center of the screen, with Odyssey Desktop's offset.
const ohc::Vector3f32 translation{0.0f, -0.0635f, 0.0f};
ohc::client_zero(handle, client, ohc::UserObj{nullptr, nullptr}, device,
                 &translation, ohc::Vector2f32{0.5f, 0.5f}, nullptr,
                 [](void *, const ohc::Error *error, ohc::ZeroOutcome outcome) {
                     if (error) {
                         std::printf("Could not zero: %s\n", error->message);
                     } else if (outcome == ohc::ZeroOutcome::NO_AIM) {
                         std::puts("Aim at the screen, then zero again");
                     }
                 });
```

**Rust**

```rust
use odyssey_hub_client::client::ZeroOutcome;
use odyssey_hub_server_interface::{Vector2, Vector3};

// Zero against the center of the screen, with Odyssey Desktop's offset.
let outcome = client
    .device(device.clone())
    .zero(Some(Vector3 { x: 0.0, y: -0.0635, z: 0.0 }), Vector2 { x: 0.5, y: 0.5 }, None)
    .await?;
if outcome == ZeroOutcome::NoAim {
    println!("Aim at the screen, then zero again");
}
```

<!-- /tabs -->

> [!NOTE]
> A zero set from your app lasts until Odyssey Desktop restarts. To keep it,
> call `save_zero`, or ask the user to select **Save zero** in Odyssey Desktop.

### Keep the sight offset

`zero` replaces the sight offset with `translation`, including an offset the
user measured. Leave `translation` out to change only the angle: pass `null` in
C#, C++ and C, or `None` in Python and Rust.

Odyssey Desktop 0.7.5 and older can't keep the sight offset. With them, such a
call fails with `DesktopTooOld` as the [reason](./errors.md). Pass an offset in
that case:

```csharp
try
{
    await client.Zero(device, null, target, trackingEvent);
}
catch (Ohc.uniffi.ClientException.RpcFailure error)
    when (error.source.Reason() == Ohc.uniffi.FailureReason.DesktopTooOld)
{
    await client.Zero(device, translation, target, trackingEvent);
}
```
