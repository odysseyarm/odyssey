<!-- order: 2 -->
<!-- description: Connect to Odyssey Desktop and print where every device is aimed. -->

# Quickstart

In this quickstart, you run a program that connects to Odyssey Desktop and
prints the aimpoint of every device it tracks.

## Prerequisites

- The SDK for your language. See [Installation](./install.md).
- Odyssey Desktop running on the same computer, with a device connected and the
  screen calibrated.

## Print each device's aimpoint

Each tab has a complete program for one language:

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

If everything worked, the program prints a line for each tracking event, with
the device's aimpoint. Move the device's aim around the screen and watch the
numbers change: `(0, 0)` is the top-left corner of the screen, and `(1, 1)` is
the bottom-right corner.

These programs are based on the samples in the repository, which show more of
the API: [Python](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-uniffi/samples/py/odyhubclient),
[C#](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-uniffi/dotnet/OdysseyHubClient/OdysseyHubClient.Test),
[C](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-ffi/samples/c/odyssey-hub-client),
[C++](https://github.com/odysseyarm/odyssey/tree/master/sdk/odyssey-hub-client-ffi/samples/cpp/odyssey-hub-client)
and [Rust](https://github.com/odysseyarm/odyssey/blob/master/crates/odyssey-hub-client/src/bin/client.rs).

## Troubleshooting

When you run the quickstart program, you might encounter the following issues.

### The program can't connect

The C and C++ programs print `Could not connect to Odyssey Desktop`. In C#,
Python, and Rust, the connect call fails with a connection error.

This issue occurs when Odyssey Desktop is not running on the computer that runs
the program. To resolve this issue, start Odyssey Desktop, then run the program
again.

### Nothing prints

This issue occurs when no device is tracking. Tracking events arrive only while
a device can see a calibrated screen. To resolve this issue, check that Odyssey
Desktop shows the device as tracking.

## Next steps

- [Coordinate system](./coordinate-systems.md): what the aimpoint and pose mean.
- [Tracking events](./tracking.md): every other event and field.
