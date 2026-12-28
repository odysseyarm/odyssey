<!-- order: 2 -->
<!-- description: Connect to Odyssey Desktop and print where every device is aimed. -->

# Quickstart

In this quickstart, you run a program that connects to Odyssey Desktop and
prints where every device is aimed and where its shots land.

## Prerequisites

- The SDK for your language. See [Installation](./install.md).
- Odyssey Desktop running on the same computer, with a device connected and the
  screen calibrated.

## Print where each device is aimed

The program uses a `Session`, which is made for apps with a loop, such as games.
It connects in the background, and again whenever Odyssey Desktop restarts. Call
`update` once per frame, then read what you need. Nothing changes until the next
update, and the SDK never calls into your code.

Each tab has a complete program for one language:

<!-- tabs: lang -->

**C#**

```csharp
using Ohc = OdysseyArm.HubClient;

using var session = new Ohc.uniffi.Session();
while (true)
{
    session.Update();
    if (session.Desktop() != Ohc.uniffi.Desktop.Connected)
        Console.WriteLine("Waiting for Odyssey Desktop");

    foreach (var device in session.Devices())
    {
        if (session.Aim(device.Uuid) is { } aim)
            Console.WriteLine($"{device.Name}: aimpoint ({aim.Aimpoint.X:F3}, {aim.Aimpoint.Y:F3})");
    }
    while (session.NextEvent() is { } sessionEvent)
    {
        if (sessionEvent is Ohc.uniffi.SessionEvent.Shot { Aim: { } hit })
            Console.WriteLine($"shot at ({hit.Aimpoint.X:F3}, {hit.Aimpoint.Y:F3})");
    }
    Thread.Sleep(16); // A game waits for its next frame here.
}
```

**Python**

```python
import time
import ohc_uniffi as ohc

session = ohc.Session()
while True:
    session.update()
    if session.desktop() != ohc.Desktop.CONNECTED:
        print("Waiting for Odyssey Desktop")

    for device in session.devices():
        aim = session.aim(device.uuid)
        if aim is not None:
            print(f"{device.name}: aimpoint ({aim.aimpoint.x:.3f}, {aim.aimpoint.y:.3f})")
    while (event := session.next_event()) is not None:
        if event.is_shot() and event.aim is not None:
            print(f"shot at ({event.aim.aimpoint.x:.3f}, {event.aim.aimpoint.y:.3f})")
    time.sleep(0.016)  # A game waits for its next frame here.
```

**C**

```c
#ifndef _WIN32
#define _POSIX_C_SOURCE 199309L /* for nanosleep */
#endif
#include <ohc.h>

#include <stdio.h>
#ifdef _WIN32
#include <windows.h>
static void wait_for_next_frame(void) { Sleep(16); }
#else
#include <time.h>
static void wait_for_next_frame(void) {
    struct timespec ts = {0, 16000000L};
    nanosleep(&ts, NULL);
}
#endif

int main(void) {
    struct ohc_Session *session = session_new(OHC_VERSION);
    if (session == NULL) {
        return 1;
    }
    for (;;) {
        session_update(session);
        if (session_desktop(session) != OHC_DESKTOP_CONNECTED) {
            puts("Waiting for Odyssey Desktop");
        }

        uintptr_t len;
        const struct ohc_Device *devices = session_devices(session, &len);
        for (uintptr_t i = 0; i < len; i++) {
            struct ohc_TrackingEvent aim;
            if (session_aim(session, devices[i].uuid, &aim)) {
                printf("%s: aimpoint (%.3f, %.3f)\n", (const char *)devices[i].name, aim.aimpoint.x, aim.aimpoint.y);
            }
        }
        struct ohc_SessionEvent event;
        while (session_next_event(session, &event)) {
            if (event.tag == OHC_SESSION_EVENT_SHOT && event.shot.has_aim) {
                printf("shot at (%.3f, %.3f)\n", event.shot.aim.aimpoint.x, event.shot.aim.aimpoint.y);
            }
        }
        wait_for_next_frame();
    }
}
```

Call `session_free` when your app closes.

**C++**

```cpp
#include <ohc_extras.hpp>

#include <chrono>
#include <cstdio>
#include <thread>

int main() {
    ohc::extras::Session session;
    if (!session) {
        return 1;
    }
    for (;;) {
        session.update();
        if (session.desktop() != ohc::Desktop::CONNECTED) {
            std::puts("Waiting for Odyssey Desktop");
        }

        for (const ohc::Device &device : session.devices()) {
            ohc::TrackingEvent aim;
            if (session.aim(device.uuid, aim)) {
                std::printf("%s: aimpoint (%.3f, %.3f)\n", reinterpret_cast<const char *>(device.name),
                            aim.aimpoint.x, aim.aimpoint.y);
            }
        }
        ohc::SessionEvent event;
        while (session.next_event(event)) {
            if (event.tag == ohc::SessionEvent::Tag::SHOT && event.SHOT._0.has_aim) {
                const ohc::Vector2f32 hit = event.SHOT._0.aim.aimpoint;
                std::printf("shot at (%.3f, %.3f)\n", hit.x, hit.y);
            }
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(16)); // A game waits for its next frame here.
    }
}
```

**Rust**

```rust
use std::time::Duration;

use odyssey_hub_client::session::{Desktop, Session, SessionEvent};

fn main() -> std::io::Result<()> {
    let mut session = Session::new()?;
    loop {
        session.update();
        if session.desktop() != Desktop::Connected {
            println!("Waiting for Odyssey Desktop");
        }

        for device in session.devices() {
            if let Some(aim) = session.aim(device.uuid) {
                println!("{}: aimpoint ({:.3}, {:.3})", device.name(), aim.aimpoint.x, aim.aimpoint.y);
            }
        }
        while let Some(event) = session.next_event() {
            if let SessionEvent::Shot { aim: Some(aim), .. } = event {
                println!("shot at ({:.3}, {:.3})", aim.aimpoint.x, aim.aimpoint.y);
            }
        }
        std::thread::sleep(Duration::from_millis(16)); // A game waits for its next frame here.
    }
}
```

<!-- /tabs -->

If everything worked, the program prints a line for each device in every frame.
Move the device's aim around the screen and watch the numbers change: `(0, 0)`
is the top-left corner of the screen, and `(1, 1)` is the bottom-right corner.

## What a session has

| Call | What you get |
|---|---|
| `desktop` | `Connected`, `NotRunning`, or `TooOld` when the user has to update Odyssey Desktop. Version 0.7.5 and earlier are too old for a session. |
| `devices` | The connected devices. |
| `screens` | The calibrated screens, with their corners. |
| `aim` | Where a device is aimed now. Nothing if that isn't a calibrated screen. |
| `new_aims` | Every aim of a device since the last frame, to draw or measure its whole movement. |
| `next_event` | The next `Shot`, `Zeroed`, `ZeroSaved` or `Battery` event. A shot has the aim from the moment the trigger broke, so you don't need to [find it yourself](./shots.md). |
| `zero`, `reset_zero`, `save_zero` | [Zero](./zeroing.md) a device. A later `Zeroed` or `ZeroSaved` event says whether it worked. |
| `dropped_aims` | How many aims were lost because your app didn't call `update` for more than a second. Shots and other events are kept until you take them. |

Use a session from one thread at a time.

## Without a frame loop

An app without a loop, such as a tool that records data, can wait for events
instead. A `Client` has every event and call of the SDK, but it doesn't connect
again by itself. These programs print every tracking event:

<!-- tabs: lang -->

**C#**

```csharp
using System.Threading.Channels;
using Ohc = OdysseyArm.HubClient;

using var client = new Ohc.Client();
await client.Connect();

var events = Channel.CreateUnbounded<(Ohc.uniffi.Event?, Ohc.uniffi.ClientException?)>();
_ = client.SubscribeEvents(events.Writer);

await foreach (var (ev, error) in events.Reader.ReadAllAsync())
{
    if (error != null)
    {
        Console.WriteLine($"Stream ended: {error.Message}");
        break;
    }
    if (ev is Ohc.uniffi.Event.DeviceEvent deviceEvent &&
        deviceEvent.V1.Kind is Ohc.uniffi.DeviceEventKind.TrackingEvent tracking)
    {
        var aim = tracking.V1.Aimpoint;
        Console.WriteLine($"{Convert.ToHexString(deviceEvent.V1.Device.Uuid)}: aimpoint ({aim.X:F3}, {aim.Y:F3})");
    }
}
```

**Python**

```python
import asyncio
import ohc_uniffi as ohc

async def main():
    client = ohc.Client()
    await client.connect()
    stream = await client.subscribe_events()
    while True:
        event = await stream.next()
        if not event.is_device_event():
            continue
        device_event = event[0]
        if device_event.kind.is_tracking_event():
            tracking = device_event.kind[0]
            uuid = device_event.device.uuid.hex()
            print(f"{uuid}: aimpoint ({tracking.aimpoint.x:.3f}, {tracking.aimpoint.y:.3f})")

asyncio.run(main())
```

**C**

```c
#ifndef _WIN32
#define _POSIX_C_SOURCE 199309L /* for nanosleep */
#endif
#include <ohc.h>

#include <stdatomic.h>
#include <stdio.h>
#ifdef _WIN32
#include <windows.h>
static void sleep_ms(unsigned ms) { Sleep(ms); }
#else
#include <time.h>
static void sleep_ms(unsigned ms) {
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000L};
    nanosleep(&ts, NULL);
}
#endif

enum Status { CONNECTING, CONNECTED, ENDED };

static atomic_int status = CONNECTING;

static void wait_while(enum Status current) {
    while (atomic_load(&status) == (int)current) {
        sleep_ms(10);
    }
}

static void on_event(void *userdata, const struct ohc_Error *error, const struct ohc_Event *event) {
    (void)userdata;
    if (error != NULL) {
        atomic_store(&status, ENDED);
        return;
    }
    if (event->tag != OHC_EVENT_DEVICE_EVENT) {
        return;
    }
    const struct ohc_DeviceEvent *device_event = &event->device_event;
    if (device_event->kind.tag == OHC_DEVICE_EVENT_KIND_TRACKING_EVENT) {
        const struct ohc_TrackingEvent *tracking = &device_event->kind.tracking_event;
        printf("aimpoint (%.3f, %.3f)\n", tracking->aimpoint.x, tracking->aimpoint.y);
    }
}

static void on_connect(void *userdata, const struct ohc_Error *error) {
    (void)userdata;
    if (error != NULL) {
        printf("Could not connect to Odyssey Desktop: %s\n", error->message);
    }
    atomic_store(&status, error == NULL ? CONNECTED : ENDED);
}

int main(void) {
    struct ohc_Handle *handle = rt_init(OHC_VERSION);
    if (handle == NULL) {
        return 1;
    }
    struct ohc_Client *client = client_new();
    const struct ohc_UserObj no_userdata = {NULL, NULL};

    client_connect(handle, client, no_userdata, on_connect);
    wait_while(CONNECTING);
    if (atomic_load(&status) == CONNECTED) {
        struct ohc_Subscription *events = client_subscribe_events(handle, client, no_userdata, on_event);
        wait_while(CONNECTED);
        subscription_free(events);
    }

    client_free(client);
    rt_free(handle);
    return 0;
}
```

The SDK calls your callbacks on its own threads. What a callback gets is only
valid until it returns. To use the data on your main thread, copy it and pass it
there yourself.

**C++**

```cpp
#include <ohc.hpp>

#include <cstdio>
#include <future>
#include <memory>

static std::promise<bool> connected;
static std::promise<void> ended;

static void onConnect(void *, const ohc::Error *error) {
    if (error) {
        std::printf("Could not connect to Odyssey Desktop: %s\n", error->message);
    }
    connected.set_value(!error);
}

static void onEvent(void *, const ohc::Error *error, const ohc::Event *event) {
    if (error) {
        ended.set_value();
        return;
    }
    if (event->tag != ohc::Event::Tag::DEVICE_EVENT) {
        return;
    }
    const ohc::DeviceEvent &device_event = event->DEVICE_EVENT._0;
    if (device_event.kind.tag == ohc::DeviceEventKind::Tag::TRACKING_EVENT) {
        const ohc::TrackingEvent &tracking = device_event.kind.TRACKING_EVENT._0;
        std::printf("aimpoint (%.3f, %.3f)\n", tracking.aimpoint.x, tracking.aimpoint.y);
    }
}

int main() {
    std::unique_ptr<ohc::Handle, decltype(&ohc::rt_free)> handle(ohc::rt_init(OHC_VERSION), ohc::rt_free);
    if (!handle) {
        return 1;
    }
    std::unique_ptr<ohc::Client, decltype(&ohc::client_free)> client(ohc::client_new(), ohc::client_free);
    const ohc::UserObj noUserdata{nullptr, nullptr};

    ohc::client_connect(handle.get(), client.get(), noUserdata, onConnect);
    if (!connected.get_future().get()) {
        return 1;
    }
    std::unique_ptr<ohc::Subscription, decltype(&ohc::subscription_free)> events(
        ohc::client_subscribe_events(handle.get(), client.get(), noUserdata, onEvent), ohc::subscription_free);
    ended.get_future().wait();
}
```

The SDK calls your callbacks on its own threads. What a callback gets is only
valid until it returns. To use the data on your main thread, copy it and pass it
there yourself.

**Rust**

```rust
use futures::StreamExt as _;
use odyssey_hub_client::client::Client;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::connect().await?;
    let mut events = client.subscribe_events().await?;
    while let Some(event) = events.next().await {
        if let Event::DeviceEvent(DeviceEvent(device, DeviceEventKind::TrackingEvent(tracking))) = event? {
            let aim = tracking.aimpoint;
            println!("{:02x?}: aimpoint ({:.3}, {:.3})", device.uuid, aim.x, aim.y);
        }
    }
    Ok(())
}
```

This example also uses `tokio` and `futures`. Add both to `Cargo.toml`, and
make sure you enable the `macros` and `rt-multi-thread` features of the tokio
crate.

<!-- /tabs -->

The samples in the repository have both kinds of program:
[Python](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-uniffi/samples/py),
[C#](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-uniffi/dotnet/OdysseyHubClient),
[C](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-ffi/samples/c/odyssey-hub-client),
[C++](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-ffi/samples/cpp/odyssey-hub-client)
and [Rust](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-hub-client/src/bin/client.rs).

## Troubleshooting

When you run the quickstart program, you might encounter the following issues.

### The program can't connect

A program with a session prints `Waiting for Odyssey Desktop`. Without one, the
connect call fails.

This issue occurs when Odyssey Desktop is not running on the computer that runs
the program. To resolve this issue, start Odyssey Desktop. A program without a
session then has to run again. If the program still waits, update Odyssey
Desktop.

### Nothing prints

This issue occurs when no device is tracking. Tracking events arrive only while
a device can see a calibrated screen. To resolve this issue, check that Odyssey
Desktop shows the device as tracking.

## Next steps

- [Coordinate system](./coordinate-systems.md): what the aimpoint and pose mean.
- [Tracking events](./tracking.md): every other event and field.
