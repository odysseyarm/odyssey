# Hub API

The Odyssey hub service, or hub for short, talks to the devices and does the tracking. It is a library, `odyssey-hub-server`. Odyssey Desktop runs it inside its own process, and `odyssey-hub` runs it without a window.

- **Desktop calls it directly,** through `HubService`. A call is a Rust function with checked types, and can't lose its connection or meet an older version.
- **Games, `odyssey-cli` and every other app use its socket,** through the calls in [`service_interface.proto`](../../crates/odyssey-hub-server-interface/proto/service_interface.proto). Several of them can be connected at once, and an app can be older or newer than the hub.

Both end in the same functions. The code behind the socket (`rpc` in `odyssey-hub-server`) only converts and checks what an app sent, then calls `HubService`. So put what a call does into `HubService`, and add a call to the socket only when an app needs it. The rest of this page has the rules for these calls and the reasons for them. The rules for reading and changing hold for `HubService` too.

| | Read | Change |
|---|---|---|
| What a call carries | Everything: the whole list | One change to what it names |
| Example | `SubscribeAccessoryMap` | `AssignAccessory` |
| If it is out of date | The next list replaces it | It could undo what another app did |

## Reading

- **`Get…` returns the state, and `Subscribe…` sends the same reply:** once at the start, then after every change. An app that shows the state needs only `Subscribe…`.
- **A reply has the whole list, never the difference.** An app that wants to know what changed compares it with the list before, by the key of the entries: the serial number of a device, the address of an accessory, the number of a screen. An app that connects late, falls behind or reconnects is then right again with the next message. With differences, it would stay wrong after missing one.
- **A slow app skips to the newest list.** It never sees every step in between, so don't put something that happens once, such as a shot, into a list.
- **What happens once is an event,** in `SubscribeEvents`. An app that falls behind loses events and can't ask for them again. Something that an app must know later as well belongs in a list.

## Changing

- **A call names what it changes and carries only that.** `AssignAccessory` has an address and what the accessory belongs to. `MoveTrackers` has the trackers to move, and the others stay.
- **No call takes back a list that the app read.** Between reading and sending, another app may have changed something, which the old list would undo. An app made with an older SDK also doesn't know the newer fields, and would erase them.
- **The hub applies the change to its newest state,** saves it and then sends the new list to everyone. One place in the hub does this for each kind of state, such as `AccessoryStore` and `ScreenGroupStore`.
- **A change is saved right away,** unless people try values before they keep them, as with a zero or the shot lookback. Those have a `Save…` call of their own.
- **A call that can't do what was asked says so.** It doesn't do something similar instead. `NOT_FOUND` means that what the call names isn't there, `INVALID_ARGUMENT` that the request can never work, and `FAILED_PRECONDITION` that it can't work now. If an app should react to a failure in its own way, add a `FailureReason`, so that it doesn't have to read the text.

## Public or internal

- **`Service` is for every app.** Released SDKs use it, so extend it only by adding calls and fields. `buf` checks this in CI. To replace a call, deprecate the old one and keep it working.
- **Never remove a call from `Service`.** Many games are never updated, so an old call may be used forever. If one really can't work anymore, keep its name and have it answer `FAILED_PRECONDITION` with a text that doesn't promise an update: "This app was made for an older version of Odyssey, so this no longer works in it." Without the name, the SDKs would say that Odyssey Desktop is too old.
- **`Internal` is for our tools and for a second Odyssey that brings the first one to the front.** It can change in any release. The rules above hold here too, but add a `Get…` only when something uses it.
- **A new field can be missing,** because the app is older. Say in the comment of the field what the hub does then. For a saved value, that is to keep it.
- **SDKs use plain numbers and text** for things like a screen number. In Rust code, use the types that check them, such as `ScreenId`.

`UpdateAccessoryInfoMap` breaks these rules, because it takes the whole list. It is deprecated and stays only for apps made with a released SDK.
