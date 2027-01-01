<!-- order: 5 -->
<!-- description: Find where a device was aimed at the moment it fired, using the shot lookback and the tracking history. -->

# Scoring shots

An impact event arrives a moment after the trigger breaks: the device detects
the shot by its recoil, and by then it may already have moved. To score a shot,
use the aimpoint from the moment the trigger broke, not the latest one.

A [session](./quickstart.md#what-a-session-has) does this for you: its `Shot`
event has the right aim. Read on if you use a `Client`.

![A timeline. Tracking events arrive every few milliseconds. The trigger breaks; the impact is detected a little later. Subtract the shot lookback from the impact's timestamp and use the tracking event closest to that time.](./images/shot-timing.svg)

Each device has a **shot lookback**: how far before a detected shot to look for
its aim, in milliseconds. It makes up for the time from the trigger break to the
moment the device detects the recoil. Users set it for each device in Odyssey
Desktop, and your app reads it with `get_shot_lookback`. Older SDKs call it the
shot delay, as in `get_shot_delay`.

<!-- steps -->
1. Create one `TrackingHistory` for each device, and `push` every tracking
   event into it. It keeps the last N events, where N is the capacity you create
   it with.
2. When an impact arrives, subtract the device's shot lookback, converted to
   microseconds, from the impact's `timestamp`.
3. Call `get_closest` with that time to get the closest tracking event from the
   history, and score its `aimpoint`.
<!-- /steps -->

Impacts from accessories, such as Bluetooth magazines, have no device clock:
their `timestamp` is `0xFFFFFFFF`. For those, start from the latest tracking
event's timestamp instead of the impact's.

<!-- tabs: lang -->

**C#**

```csharp
const uint AccessoryTimestamp = 0xFFFFFFFF;

// The device timestamp at which the trigger broke.
static uint ShotTimestamp(Ohc.uniffi.TrackingHistory history, uint impactTs, ushort shotLookbackMs)
{
    if (impactTs == AccessoryTimestamp && history.Latest() is { } latest)
        impactTs = latest.Timestamp;
    return unchecked(impactTs - (uint)shotLookbackMs * 1000u);
}

// For each device: var history = new Ohc.uniffi.TrackingHistory(1000), then
// history.Push(tracking) for every tracking event, and
// var shotLookbackMs = await client.GetShotLookback(device). On an impact:
var shot = history.GetClosest(ShotTimestamp(history, impact.V1.Timestamp, shotLookbackMs));
if (shot != null)
    Console.WriteLine($"hit at ({shot.Aimpoint.X:F3}, {shot.Aimpoint.Y:F3})");
```

**Python**

```python
ACCESSORY_TIMESTAMP = 0xFFFFFFFF

def shot_timestamp(history: ohc.TrackingHistory, impact_ts: int, shot_lookback_ms: int) -> int:
    """The device timestamp at which the trigger broke."""
    if impact_ts == ACCESSORY_TIMESTAMP:
        latest = history.latest()
        impact_ts = latest.timestamp if latest is not None else impact_ts
    return (impact_ts - shot_lookback_ms * 1000) & 0xFFFFFFFF

# For each device: history = ohc.TrackingHistory(1000), then
# history.push(tracking_event) for every tracking event. On an impact:
ts = shot_timestamp(history, impact.timestamp, shot_lookback_ms)
shot = history.get_closest(ts)
if shot is not None:
    print(f"hit at ({shot.aimpoint.x:.3f}, {shot.aimpoint.y:.3f})")
```

**C**

```c
#define ACCESSORY_TIMESTAMP 0xFFFFFFFFu

/* The device timestamp at which the trigger broke. */
static uint32_t shot_timestamp(struct ohc_TrackingHistory *history, uint32_t impact_ts, uint16_t shot_lookback_ms) {
    struct ohc_TrackingEvent latest;
    if (impact_ts == ACCESSORY_TIMESTAMP && tracking_history_latest(history, &latest)) {
        impact_ts = latest.timestamp;
    }
    return impact_ts - (uint32_t)shot_lookback_ms * 1000u; /* wraps like the device clock */
}

/* For each device: history = tracking_history_new(1000), then
   tracking_history_push(history, tracking) for every tracking event, and read
   its shot lookback with client_get_shot_lookback. On an impact: */
struct ohc_TrackingEvent shot;
if (tracking_history_get_closest(history, shot_timestamp(history, impact.timestamp, shot_lookback_ms), &shot)) {
    printf("hit at (%.3f, %.3f)\n", shot.aimpoint.x, shot.aimpoint.y);
}
```

**C++**

```cpp
#include <ohc_extras.hpp>

constexpr uint32_t kAccessoryTimestamp = 0xFFFFFFFF;

// The device timestamp at which the trigger broke.
uint32_t shotTimestamp(ohc::extras::TrackingHistory &history, uint32_t impactTs, uint16_t shotLookbackMs) {
    ohc::TrackingEvent latest;
    if (impactTs == kAccessoryTimestamp && history.latest(latest)) {
        impactTs = latest.timestamp;
    }
    return impactTs - uint32_t{shotLookbackMs} * 1000u; // wraps like the device clock
}

// For each device: ohc::extras::TrackingHistory history(1000), then
// history.push(tracking) for every tracking event, and read its shot lookback
// with ohc::client_get_shot_lookback. On an impact:
ohc::TrackingEvent shot;
if (history.get_closest(shotTimestamp(history, impact.timestamp, shotLookbackMs), shot)) {
    std::printf("hit at (%.3f, %.3f)\n", shot.aimpoint.x, shot.aimpoint.y);
}
```

**Rust**

```rust
use odyssey_hub_client::tracking_history::TrackingHistory;

const ACCESSORY_TIMESTAMP: u32 = u32::MAX;

/// The device timestamp at which the trigger broke.
fn shot_timestamp(history: &TrackingHistory, impact_ts: u32, shot_lookback_ms: u16) -> u32 {
    let impact_ts = match history.latest() {
        Some(latest) if impact_ts == ACCESSORY_TIMESTAMP => latest.timestamp,
        _ => impact_ts,
    };
    impact_ts.wrapping_sub(u32::from(shot_lookback_ms) * 1000)
}

// For each device: let mut history = TrackingHistory::new(1000), then
// history.push(tracking) for every tracking event, and
// let shot_lookback_ms = client.device(device.clone()).get_shot_lookback().await?. On an impact:
if let Some(shot) = history.get_closest(shot_timestamp(&history, impact.timestamp, shot_lookback_ms)) {
    println!("hit at ({:.3}, {:.3})", shot.aimpoint.x, shot.aimpoint.y);
}
```

<!-- /tabs -->

The [Python sample](https://github.com/odysseyarm/odyssey/blob/master/sdk/odyssey-hub-client-uniffi/samples/py/odyhubclient/main.py)
shows this in a complete program.

> [!WARNING]
> Some tracking events currently have `timestamp` 0 (see
> [Timestamps](./tracking.md#timestamps)). Don't push those into the history,
> or a lookup near 0 can return one of them.

Users can change the shot lookback while your app runs. To keep your copy current,
subscribe to changes with `subscribe_shot_lookback`.
