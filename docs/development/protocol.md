# Device protocol

A host sends control requests to a tracker, dongle, or marker board. Each
request gets one reply. Trackers also stream sensor reports. Firmware updates
use a shared OTA protocol that can run without a compatible control version.

## Protocol at a glance

| Protocol detail | Rule |
|---|---|
| Session start | The host sends [`Hello`](#session-start) first. The device selects a protocol version both peers support, and the host checks the report layout. |
| Control traffic | Each request and reply carries a postcard-rpc header with a schema key and a request ID. A device answers an unsupported request with `Error::Unsupported` if it can read the request ID. |
| Report traffic | Trackers stream measurements with a one-byte tag and no RPC header. |
| Wireless update | `Hello` advertises the OTA revision. An authorized link can carry OTA even when normal control versions do not overlap. |
| Transfer | One USB transfer, one BLE SDU, or one relayed buffer holds one or more length-prefixed messages. |
| Encoding | [Postcard](https://postcard.jamesmunns.com/wire-format) encodes lengths, tags, and message bodies. The postcard-rpc header has its own fixed layout. |
| Version | Protocol 0.6.0 uses the `v1` wire family. |

The [protocol module](../../crates/odyssey-protocol/src/v1/mod.rs) defines the types.

## Message layout

```text
transfer
├─ length │ tag │ content
├─ length │ tag │ content
└─ …

control content:  format (1 byte) │ key (8 bytes) │ request ID (2 bytes) │ request or result
report content:   measurement
```

The length is a postcard `u16`. It occupies one byte below 128 and two bytes from
128 upward. It counts the tag and the content. A reader uses it to find the next
message, so it can skip a message that it cannot decode.

The tag selects a variant of the message enum for that direction.

| Direction | Enum | Tags |
|---|---|---|
| Host to tracker | `HostMsg` | 0 `Request` |
| Tracker to host | `UnitMsg` | 0 to 6 reports, 7 `Response`, 8 `PairingResult`, 9 `ImageStatus`, 10 `ImageChunk`, 11 `ImageObject`, 12 `Vendor` |
| Host to dongle | `HostToDongle` | 0 `Request`, 1 `Relay` |
| Dongle to host | `DongleToHost` | 0 `Response`, 1 `DevicesChanged`, 2 `PairingResult`, 3 `AccessoryCompletion`, 4 `AccessoryEvent`, 5 `Relay` |

The seven report tags are `MarkersReport`, `SparseMarkersReport`, `AccelReport`,
`AccelBatch`, `ImpactReport`, `BatteryReport`, and `LegacyCombinedMarkersReport`,
in that order. Reports hold the lowest tags so that each tag stays one byte.

Only `Request` and `Response` carry the postcard-rpc header. Events such as
`PairingResult` and the `Relay` envelope carry a tag and a postcard payload.

## Worked examples

The [wire test](../../crates/odyssey-protocol/tests/v1_wire.rs) checks every
listing in this section against the encoder.

### Control request

The host reads the name of a tracker with request ID 300.

```text
0e                       length: 14 bytes follow
00                       tag: HostMsg::Request
d0                       format: 8-byte key, 2-byte request ID
82 c6 cd 56 e2 f5 ef 76  key of Request::ReadProp
2c 01                    request ID 300, low byte first
01                       Request::ReadProp
02                       PropId::Name
```

### Control reply

The tracker answers under the same request ID. Its name is `ody`.

```text
13                       length: 19 bytes follow
07                       tag: UnitMsg::Response
d0                       format: 8-byte key, 2-byte request ID
20 14 71 d0 c6 d2 4b 77  key of Response::Prop
2c 01                    request ID 300
00                       Result::Ok
02                       Response::Prop
02                       Prop::Name
03 6f 64 79              3 bytes of text: "ody"
```

### Refusal

A tracker that cannot serve the request answers with an error code. Every
refusal uses the key of `Error`.

```text
0e                       length: 14 bytes follow
07                       tag: UnitMsg::Response
d0                       format: 8-byte key, 2-byte request ID
fd a5 fa af 61 64 51 d4  key of Error
2c 01                    request ID 300
01                       Result::Err
00                       Error::Unsupported
```

### Report

A tracker reports an impact at timestamp 300. The whole message is 4 bytes.

```text
03                       length: 3 bytes follow
04                       tag: UnitMsg::ImpactReport
ac 02                    timestamp 300
```

### Relayed report

A dongle wraps a transfer from tracker `01 02 03 04 05 06` and forwards it. The
dongle does not decode the inner bytes.

```text
0e                       length: 14 bytes follow
05                       tag: DongleToHost::Relay
06 01 02 03 04 05 06     6-byte tracker UUID
01                       Channel::Data
04                       4 bytes of tracker transfer follow
03 04 ac 02              the report transfer, unchanged
```

## Command keys

A key is an 8-byte hash that postcard-rpc computes at compile time. Its inputs are
the path `odyssey/<enum>/<variant>` and the schema of the variant payload.
`Request::ReadProp` hashes `odyssey/Request/ReadProp` with the schema of `PropId`.
A refusal uses the key of `Error` at the path `odyssey/Error`.

Two builds produce the same key for a command only when they agree on its name
and on the layout of its payload. A receiver decodes the request or result with
the enum decoder. It then accepts the message only when the header key equals the
key of the decoded variant. Firmware stores one key table for that check instead
of one decoder per key.

The key prevents one failure. Without it, bytes written for one layout can decode
cleanly under another layout, and the receiver then obeys a wrong command or wrong
values. With it, the receiver refuses the message.

A key does not detect a change of meaning under an unchanged layout. The protocol
version and the capability bits cover that case.

The [RPC module](../../crates/odyssey-protocol/src/v1/rpc.rs) lists every keyed
variant. Senders always write an 8-byte key and a 2-byte request ID. The request
ID is chosen by the host and is never 0.

### Code enums

`PropId`, `ConfigId`, `Error`, `DeviceKind`, and the other code enums are numeric
codes without payloads. The [`code_enum` macro](../../crates/odyssey-protocol/src/v1/macros.rs)
encodes each as a postcard `u16` and decodes an unlisted code as `Unknown`. This
is an Odyssey design choice. Protocol Buffers open enums and FIDL flexible enums
work the same way.

The schema of a code enum is the schema of `u16`, so a new code leaves every key
unchanged. The key therefore cannot show whether a peer knows a given code. A
handler that receives `Unknown` must refuse the request with an error.

A code enum cannot carry data. An enum whose variants hold data, such as
`ConfigValue` inside `WriteConfig`, is part of the schema of the command that
contains it. Adding a variant to such an enum changes the key of that command.

## Division between postcard-rpc and Odyssey

| Part | Defined by |
|---|---|
| Encoding of values | postcard |
| Schema of a payload type | postcard-schema |
| Control header layout and key hash | [postcard-rpc](https://docs.rs/postcard-rpc/0.12.1/postcard_rpc/header/index.html) |
| Lengths, tags, and several messages in one transfer | Odyssey [frame reader and writer](../../crates/odyssey-protocol/src/v1/frame.rs) |
| Report tags and the report schema hash | Odyssey |
| Dispatch, links, and the dongle relay | Odyssey |

Odyssey does not use the server or client runtime of postcard-rpc. Its transports
carry several messages in one transfer and route trackers through a dongle.

A postcard-rpc topic carries a one-way message with no RPC reply. Odyssey sends
sensor reports in its own compact format instead of using postcard-rpc topics.
`Hello` is a control request with a reply.

Reports stay outside postcard-rpc because of their size. A report tag is 1 byte.
The control header that Odyssey writes is 11 bytes, and the smallest header that
postcard-rpc defines is 3 bytes. One IMU report is 31 bytes with its tag and
length, as the [encoded byte budgets](report-streaming.md#encoded-byte-budgets) show.
`Hello` compares the report layout once per session instead.

## Links

| Link | Control traffic | Streamed reports |
|---|---|---|
| Direct USB | Bulk OUT requests and bulk IN responses/events | Shared bulk IN, after waiting responses |
| BLE | Separate control L2CAP channel | Separate data L2CAP channel |
| Dongle relay | `Relay` with `Channel::Control` | `Relay` with `Channel::Data` |

The BLE channels prevent queued reports from occupying the control queue.
The host sends unit requests on the control channel only.
Units use bulk USB requests. The dongle also accepts requests addressed to
itself through EP0. Dongle events and relayed traffic arrive on bulk IN.
The [dongle protocol](../../crates/odyssey-protocol/src/v1/dongle.rs) defines those messages.

Every link uses the shared [frame reader and writer](../../crates/odyssey-protocol/src/v1/frame.rs).
[Report streaming](report-streaming.md) describes relay sizing and report packing.

## Session start

`Hello` is the first exchange on each link.

1. On USB, the host reads the interface format generation before it sends
   protocol bytes.
2. The host sends `Request::Hello` with the inclusive range of protocol versions
   that it speaks.
3. The device replies with `Response::Hello`.
4. The host validates the reply and enters `Ready`, keeps an update-only link,
   or reports why the link cannot be used.

| `Hello` reply field | Content |
|---|---|
| `kind` | Tracker, dongle, or marker board. |
| `product_id`, `serial` | USB product ID and hardware UUID. |
| `firmware_semver`, `firmware_version` | Firmware version and complete firmware identity. |
| `protocol` | Inclusive range of protocol versions that the device speaks. |
| `selected_protocol` | The newest version in both ranges, or none when the ranges share no version. |
| `data_schema_hash` | `DATA_SCHEMA_HASH` of the device build. |
| `capabilities` | One bit per optional feature. |
| `ota_revision` | OTA wire revision available on the link, or zero when unavailable. A dongle advertises its relay revision support. |
| `ota_bootloader`, `ota_netcore` | Installed tracker bootloader version and network-core release for wireless update selection. Zero means unavailable. |
| `max_message` | Largest transfer in bytes that the device accepts on this link. |

The device selects the newest version that both ranges contain. The `Hello`
reply carries only the device's range. If the device selects no version, the
host compares that range with the range it sent to diagnose the mismatch.

`v1` names the negotiated wire family. It does not mean protocol SemVer 1.0.0
or implementation maturity.

| Check | Required behavior |
|---|---|
| USB format generation | Reject unsupported formats before decoding or sending protocol traffic. Firmware with format byte zero requires a USB update. |
| Protocol selection | Require valid advertised ranges and a selection supported by both peers. Missing or invalid selection fails closed without entering `Ready`. |
| No common version | An older device can enter `UpdateOnly` when the link offers a supported OTA revision. Otherwise the host reports `UpdateRequired`. Newer tracker firmware reports `DesktopUpdateRequired`. |
| Missing relayed or BLE `Hello` | Require direct USB for an update rather than guessing the protocol. |
| Capability bits | Gate optional features even when protocol ranges overlap. |
| Selected-version data-schema mismatch | Refuse report streams on released builds while keeping control available. Development builds warn and continue. |
| Peer message limit | Never send a transfer larger than the peer advertises. |

`DATA_SCHEMA_HASH` is a compile-time postcard-schema key over the seven report
payloads in wire-tag order. It guards the reports, which carry no key of their own.
`Hello` has its own key, so changes to other commands do not change it.

[Protocol constants](../../crates/odyssey-protocol/src/version.rs) define the
numeric wire version independently from firmware identity. Firmware identities
may include development suffixes. Wire versions do not.

### Version pairs

A build speaks every version from the compatible floor of its protocol version
through that version. Before protocol 1.0, the floor is patch 0 of the same minor
version, so a minor version change can break compatibility. For 0.0.x, a patch
change can also break it. Every build advertises 0.6.0 only at present.

| Desktop and firmware | Result |
|---|---|
| Same version | `Ready`. Every command works. |
| Compatible versions | `Ready` at the newest shared version. This includes `0.6.0` with `0.6.1`, and `1.2.0` with `1.3.0`. Capability bits gate optional commands. |
| Older device, disjoint ranges, supported OTA | `UpdateOnly`. Normal commands and sensor streams are unavailable until the firmware update succeeds. |
| Older device, disjoint ranges, no supported OTA | `UpdateRequired`. Use USB to update. |
| Newer tracker firmware, disjoint ranges | `DesktopUpdateRequired`. Update Desktop first. |

The hub exposes compatibility outcomes through `Device.gate` and the
`control`, `dfu`, and `events_connected` fields. SDK clients must preserve those
gates and treat unrecognized gate values as requiring a client update.
Firmware release dependencies such as `min_desktop` and bootloader requirements
are separate [update checks](../../firmware/manifests/README.md).

## Wireless updates

The [OTA codec](../../crates/odyssey-protocol/src/ota.rs) defines the request and
status bytes for trackers and marker boards. Trackers carry those bytes in
`Request::Ota` and `Response::Ota` over their control link. Marker boards carry
them over their OTA GATT characteristic, directly or through a dongle. The
transport determines the chunk limit. Existing link authorization and image
checks apply in update-only sessions.

The OTA revision is independent of the control version. Keep the baseline OTA
requests, replies, and discovery exchange readable across control breaks.
Desktop can then update older firmware without decoding its settings or sensor
reports. USB remains the recovery path and is required for dongle firmware and
tracker bootloader updates.

## Receiver behavior

A receiver decodes each message within its declared length. It rejects truncated
bytes and trailing bytes instead of supplying absent fields.

| Input | Result |
|---|---|
| Length that is zero, broken, or longer than the rest of the transfer | The reader stops. The next message boundary cannot be established, so the rest of the transfer is lost. |
| Message longer than `MAX_MESSAGE` | The message is skipped. |
| Tag that the receiver does not define | The message is skipped. |
| Known tag with a payload that does not decode, or with leftover bytes | The message is skipped. |
| Request with a key that the device does not define, or with an undecodable body | The device answers `Error::Unsupported` under the request ID. |
| Request with an unreadable header or request ID 0 | The message is skipped. No reply follows. |
| Reply with a key that the host does not define, or with an undecodable body | The host skips the reply. The request runs into its timeout. |
| Code in a code enum that the receiver does not list | The value decodes as `Unknown`. |

A skipped message does not hide the messages after it in the same transfer. Only a
broken length loses the rest of the transfer.

## Change the protocol

Pick the row that matches the goal. Every added `Request`, `Response`,
`DongleRequest`, or `DongleResponse` variant goes after the last existing variant.

The body after the header starts with the postcard variant tag, which is the
position of the variant in its enum. A receiver decodes that tag first and checks
the key second. Inserting, reordering, or removing a variant shifts the tags of the
variants after it. A peer built without the change then decodes those tags as
different commands, the keys disagree, and it refuses every shifted command. The
keys of the shifted variants do not change. The
[wire test](../../crates/odyssey-protocol/tests/v1_wire.rs) therefore also pins the
tags of `Hello`, `Ota`, and the last `Request` and `Response` variants. That catches
an insertion or a removal in either enum, but not every reorder.

| Goal | Change | Effect on a peer built without it |
|---|---|---|
| Add a command | Append a `Request` variant and list it in the [RPC module](../../crates/odyssey-protocol/src/v1/rpc.rs). The build fails until it is listed. | The device answers `Error::Unsupported` for that command. Every other command works. |
| Return a different result | Append a `Response` variant together with the request that it answers. | The peer never sends that request, so it never waits for that reply. |
| Add a dataful variant inside an existing command | If existing peers still need the command, leave its enum unchanged and append a command for the new operation. If rejecting the existing command is acceptable, change it under a breaking control version instead. | Changing the nested enum changes the enclosing key, so even requests using an unchanged variant are refused. |
| Change the payload of a command | Append a second variant and keep the existing one in place. | Same as an added command. |
| Retire a command | Keep the variant in place and answer it with `Error::Unsupported`. | The peer receives a refusal. The tags of later variants stay unchanged. |
| Add a value to a code enum such as `Error` or `PropId` | Add the code. | The peer decodes it as `Unknown`. No key changes. |
| Add an event | Append a variant after the last variant of `UnitMsg` or `DongleToHost`. Events carry no key, so a released event payload is never edited. | The peer skips the unknown tag. |
| Add an optional feature | Add a capability bit and gate the feature on it. | The host leaves the feature off. |
| Change a report, or edit a released command or event | Raise the version to start a new compatible range. Report tags and schemas are identical across an advertised range. | Normal traffic stops when the ranges share no version. A build that skips the version change still differs in `DATA_SCHEMA_HASH`, so a released host refuses its report streams. |
| Change the bootstrap incompatibly | Change the USB format generation. | The host rejects the device before decoding. |

Additive changes keep the released keys, tags, and report schema readable. A
pre-1.0 patch bump (outside `0.0.x`) and a stable-major minor bump keep the
previous compatible range.

Editing a variant in place changes its key. The two sides of a link then fail in
different ways.

| Edit in place | Peer built without it receives the request | Peer built without it receives the reply |
|---|---|---|
| Changed payload of a variant | Answers `Error::Unsupported` for that command only. | Skips that reply as malformed. The request runs into its timeout. |
| Renamed variant | Same as a changed payload. | Same as a changed payload. |
| Inserted, reordered, or removed variant | Answers `Error::Unsupported` for every variant whose position moved. | Skips every reply whose position moved. Those requests run into their timeouts. |

Keep the `Hello`, `Error`, and baseline OTA keys and tags stable across control
breaks. The dongle relay envelope must still carry the update exchange. The
[wire tests](../../crates/odyssey-protocol/tests/v1_wire.rs) pin these parts of
the bootstrap.

Run the wire and schema checks with their required features:

```sh
cargo test --locked --offline -p odyssey-protocol --features serde --test v1_wire
cargo test --locked --offline -p odyssey-protocol --features schema --test schema_evolution
```

The [schema evolution test](../../crates/odyssey-protocol/tests/schema_evolution.rs)
checks that a changed control schema cannot dispatch as an existing command. Host tests cover decoding,
encoding, reconstruction, ordering, and packing bounds. They do not exercise
firmware loops or establish radio latency, USB throughput, or update recovery.

Tracking recordings bind their header to the protocol version and data-schema
hash. A reader rejects a missing or mismatched header. Protocol changes must
account for that recording boundary as well.

## Size limits

The [protocol limits](../../crates/odyssey-protocol/src/v1/limits.rs) and the
[OTA types](../../crates/odyssey-protocol/src/v1/ota.rs) hold these constants.

| Limit | Bytes | Constant |
|---|---|---|
| Largest message | 256 | `MAX_MESSAGE` |
| Largest tracker transfer that a dongle relays | 243 | `MAX_RELAYED_TRANSFER` |
| Largest OTA data chunk | 220 | `MAX_OTA_DATA` |
| Tag and header before a request or result | 12 | 1 tag byte and the 11-byte header |

An OTA chunk carries at most 220 data bytes so that a worst-case control request
fits one relayed transfer.

## Code locations

| Subject | File |
|---|---|
| Message enums and commands | [`v1/tracker.rs`](../../crates/odyssey-protocol/src/v1/tracker.rs), [`v1/dongle.rs`](../../crates/odyssey-protocol/src/v1/dongle.rs) |
| Keys and control headers | [`v1/rpc.rs`](../../crates/odyssey-protocol/src/v1/rpc.rs) |
| Lengths, tags, and frame I/O | [`v1/frame.rs`](../../crates/odyssey-protocol/src/v1/frame.rs) |
| `Hello` and version selection | [`v1/hello.rs`](../../crates/odyssey-protocol/src/v1/hello.rs), [`version.rs`](../../crates/odyssey-protocol/src/version.rs) |
| Capability bits | [`v1/capabilities.rs`](../../crates/odyssey-protocol/src/v1/capabilities.rs) |
| Report payloads | [`reports.rs`](../../crates/odyssey-protocol/src/reports.rs) |
| Size limits | [`v1/limits.rs`](../../crates/odyssey-protocol/src/v1/limits.rs) |
