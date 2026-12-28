<!-- order: 7 -->
<!-- description: Find out why a call failed, and what your app can do about it. -->

# Errors

A call to Odyssey Desktop can fail because of something that your app or its
user can fix. Those failures have a reason that your app can check. Every other
failure only has a text, for a log or for people.

| Reason | Meaning | What to do |
|---|---|---|
| `DesktopNotRunning` | Odyssey Desktop isn't running, or closed before it answered. | Ask the user to start it, then connect again. |
| `DesktopTooOld` | This Odyssey Desktop doesn't have the call. | Ask the user to update it, or use an older call. |
| `DeviceGone` | The device isn't in the device list anymore. | Get the device list again. |
| `DeviceNotConnected` | The device is in the list, but has no connection right now that the call can use. | Try again later. |
| `SharedExposure` | The call would change the exposure that the device's screens share. | Ask the user to give the device its own exposure in Odyssey Desktop. |

Odyssey Desktop 0.7.5 and earlier don't send the last three. With them, those
failures only have a text.

<!-- tabs: lang -->

**C#**

```csharp
try
{
    var screens = await client.GetScreenList();
}
catch (Ohc.uniffi.ClientException.RpcFailure error)
    when (error.source.Reason() == Ohc.uniffi.FailureReason.DesktopTooOld)
{
    Console.WriteLine("Update Odyssey Desktop");
}
```

A failed `Connect` throws `ClientException.ConnectionFailure`.

**Python**

```python
try:
    screens = await client.get_screen_list()
except ohc.ClientError.RpcFailure as error:
    if error.source.reason() != ohc.FailureReason.DESKTOP_TOO_OLD:
        raise
    print("Update Odyssey Desktop")
```

A failed `connect` raises `ClientError.ConnectionFailure`.

**C**

A callback gets null as its `error` when the call worked. Otherwise `kind` is the
reason, or `OHC_CLIENT_ERROR_RPC_FAILURE` when it isn't in the table. `message`
says what happened, for a log. `DesktopNotRunning` is
`OHC_CLIENT_ERROR_CONNECT_FAILURE`.

```c
static void on_screens(void *userdata, const struct ohc_Error *error,
                       const struct ohc_ScreenInfo *screens, uintptr_t len) {
    if (error != NULL && error->kind == OHC_CLIENT_ERROR_DESKTOP_TOO_OLD) {
        puts("Update Odyssey Desktop");
    } else if (error != NULL) {
        printf("Could not get the screens: %s\n", error->message);
    }
}
```

**C++**

A callback gets null as its `error` when the call worked. Otherwise `kind` is the
reason, or `RPC_FAILURE` when it isn't in the table. `message` says what
happened, for a log. `DesktopNotRunning` is `CONNECT_FAILURE`.

```cpp
static void onScreens(void *, const ohc::Error *error, const ohc::ScreenInfo *screens, uintptr_t len) {
    if (error && error->kind == ohc::ClientError::DESKTOP_TOO_OLD) {
        std::puts("Update Odyssey Desktop");
    } else if (error) {
        std::printf("Could not get the screens: %s\n", error->message);
    }
}
```

**Rust**

`HubNotRunning` and `HubTooOld` are the first two reasons.

```rust
use odyssey_hub_client::client::FailureReason;

match client.get_screen_list().await {
    Err(error) if error.reason() == Some(FailureReason::HubTooOld) => {
        println!("Update Odyssey Desktop");
    }
    screens => println!("{} screens", screens?.len()),
}
```

<!-- /tabs -->
