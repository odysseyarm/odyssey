<!-- order: 6 -->
<!-- description: Line up each device's aimpoint with where its shots land. -->

# Zeroing

The Odyssey tracker sits below or beside the bore, and it is never exactly
parallel to it. **Zeroing** measures that difference once, so that a device's
[aimpoint](./coordinate-systems.md#2d-the-aimpoint) lands where its shots do.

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
2. Use a stable shooting position. Aim at the center of the target and fire.
   **Keep zeroing on each shot** is checked, so each shot zeroes the tracker.
3. Aim at the center again. If the red crosshair is on the center, select
   **Save zero**. If not, fire again.
<!-- /steps -->

To fire without changing the zero, uncheck **Keep zeroing on each shot**. To
zero without firing, aim at the center of the target and press **Z**.

If your app leaves zeroing to Odyssey Desktop, it needs no zeroing code.

## Zeroing from your app

With a [session](./quickstart.md#what-a-session-has), call `zero` with the point
that the device is aimed at. It keeps the sight offset. A `Client` has more
calls:

| Call | Effect |
|---|---|
| `zero(device, translation, target)` | Zero `device` against `target`, using its current tracking. |
| `rezero(device, target, tracking_event)` | Zero `device` against `target` and keep its sight offset. |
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
  can choose or measure another offset there. If the offset doesn't matter for
  your setup, pass `(0, 0, 0)`.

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
            (struct ohc_Vector3f32){0.0f, -0.0635f, 0.0f},
            (struct ohc_Vector2f32){0.5f, 0.5f},
            on_zeroed);
```

**C++**

```cpp
// Zero against the center of the screen, with Odyssey Desktop's offset.
ohc::client_zero(handle, client, ohc::UserObj{nullptr, nullptr}, device,
                 ohc::Vector3f32{0.0f, -0.0635f, 0.0f},
                 ohc::Vector2f32{0.5f, 0.5f},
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
// None zeroes with the device's current tracking.
let outcome = client
    .device(device.clone())
    .zero(Vector3 { x: 0.0, y: -0.0635, z: 0.0 }, Vector2 { x: 0.5, y: 0.5 }, None)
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
user measured. `rezero` changes only the angle. It also accepts the tracking
event your app aimed with, so that the hub zeroes on that exact pose.

`rezero` uses a hub service that has no compatibility promise, so a release of
Odyssey Desktop can remove it. Odyssey Desktop 0.7.5 and earlier don't have it.
Without it, the call fails with `DesktopTooOld` as the [reason](./errors.md).
Fall back to `zero` in that case:

```csharp
try
{
    await client.Rezero(device, target, trackingEvent);
}
catch (Ohc.uniffi.ClientException.RpcFailure error)
    when (error.source.Reason() == Ohc.uniffi.FailureReason.DesktopTooOld)
{
    await client.Zero(device, translation, target);
}
```
