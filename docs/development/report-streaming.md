# Report streaming

ATS firmware streams sensor measurements as `UnitMsg` values over USB or BLE.
A dongle relays unit transfers without decoding their payloads. The host expands
compact reports before dispatch, so tracking and SDK subscribers receive
individual measurements.

The [protocol module](../../crates/odyssey-protocol/src/v1/mod.rs) defines the
wire contract. This guide describes transport boundaries, ordering, and
compatibility requirements for changes to that contract.

## Framing

Postcard encodes message payloads. A transfer contains consecutive messages, each
prefixed by its encoded length. Control requests and replies carry a postcard-rpc
header with the key of their command and a nonzero sequence number, followed by the
postcard-encoded request or result. Reports carry no request ID or RPC header.

Every link uses the shared [frame reader and writer](../../crates/odyssey-protocol/src/v1/frame.rs).
The reader matches the RPC key before decoding a control payload. It decodes
each message within its declared length and rejects truncated or trailing bytes.

An unknown message can be skipped when its length is valid. A request with an
unknown key or an undecodable payload receives `Error::Unsupported` under its request ID.
A broken length stops parsing that transfer because the next message boundary
cannot be established. Code enums decode unrecognized numeric codes to `Unknown`.

## Channels and relay

| Link | Control traffic | Streamed reports |
|---|---|---|
| Direct USB | Bulk OUT requests and bulk IN responses/events | Shared bulk IN, after waiting responses |
| BLE | Separate control L2CAP channel | Separate data L2CAP channel |
| Dongle relay | `Relay` with `Channel::Control` | `Relay` with `Channel::Data` |

The BLE channels prevent queued reports from occupying the control queue.
The host sends unit requests on the control channel only.
Units use bulk USB requests; the dongle also accepts requests addressed to
itself through EP0. Dongle events and relayed traffic arrive on bulk IN.
The [dongle protocol](../../crates/odyssey-protocol/src/v1/dongle.rs) defines those messages.

Relayed payloads must fit the dongle's transfer buffer after relay framing.
Firmware therefore sizes packed reports and OTA chunks to
`MAX_RELAYED_TRANSFER`, even on a direct USB link. The
[protocol limits](../../crates/odyssey-protocol/src/v1/limits.rs) and
[firmware packing target](../../firmware/atslite-common/src/packing.rs)
are the sources for byte budgets. This shared target has not been tuned for
direct USB throughput.

## Report packing and measurement time

Sparse marker reports retain occupied slot IDs and integer coordinates.
The host rejects a mask whose occupied-slot count differs from its point count.
Firmware chooses the dense or sparse encoding according to encoded size.
An IMU batch retains each report's timestamp, duration, and float values.
The [report types](../../crates/odyssey-protocol/src/reports.rs) define expansion
and the batch bound.

A sender takes the first queued message and packs only messages already waiting.
It does not wait to fill a batch. It joins only adjacent IMU reports and never
moves a report past another message. A message that does not fit starts the next
transfer. Joining and transfer packing are separate operations.

The host expands compact forms before
[stream dispatch](../../crates/odyssey-usb/src/device/vm_device/streams.rs).
The tracker uses device measurement times, not arrival spacing. A burst of
received messages therefore does not compress their measurement intervals.
Packing cannot restore a report dropped before transmission.

Reporting rate is configurable, not a capacity guarantee. Queueing,
serialization, retransmissions, and controller scheduling still add delay.
Sustainable rates and end-to-end latency require hardware measurements with
all supported connections and competing traffic present.

## Handshake and compatibility

`Hello` is the first exchange on each link. The host advertises its inclusive
protocol range. The device reports its own range and selects an implemented
version shared by both peers. Current firmware selects protocol 0.6.0 only.
Both ranges remain in the reply for no-overlap diagnosis.

`v1` names the negotiated wire family. It does not mean protocol SemVer 1.0.0
or implementation maturity. USB interface format generation is checked before
the host sends protocol bytes.

| Check | Required behavior |
|---|---|
| USB format generation | Reject unsupported formats before decoding or sending protocol traffic. Firmware with format byte zero requires a USB update. |
| Protocol selection | Require valid advertised ranges and a selection supported by both peers. Missing or invalid selection fails closed without entering `Ready`. |
| No common version | Preserve `UpdateRequired` for older devices and `DesktopUpdateRequired` for newer devices. A shared pre-1.0 major version alone does not establish compatibility. |
| Missing relayed or BLE `Hello` | Require direct USB for an update rather than guessing the protocol. |
| Capability bits | Gate optional features even when protocol ranges overlap. |
| Selected-version data-schema mismatch | Refuse report streams on released builds while keeping control available. Development builds warn and continue. |
| Peer message limit | Never send a transfer larger than the peer advertises. |

[Protocol constants](../../crates/odyssey-protocol/src/version.rs) define the
numeric wire version independently from firmware identity. Firmware identities
may include development suffixes; wire versions do not. Before protocol 1.0, a
minor version change can break compatibility. For 0.0.x, a patch change can
also break it. `Hello` has its own postcard-rpc key, so changes to other control
commands do not change it. Its schema must remain stable across protocol
families. An incompatible bootstrap change requires a USB format-generation change
so incompatible USB devices can be rejected before decoding.

The hub exposes compatibility outcomes through `Device.gate` and the
`control`, `dfu`, and `events_connected` fields. SDK clients must preserve those
gates and treat unrecognized gate values as requiring a client update.
Firmware release dependencies such as `min_desktop` and bootloader requirements
are separate [update checks](../../firmware/manifests/README.md).

## Evolution rules

Every request and reply variant has its own postcard-rpc key, derived from the path
`odyssey/<enum>/<variant>` and the schema of the variant payload. A refusal uses the
key of `Error`. The body keeps its variant tag: a receiver decodes it with the enum
decoder and then requires the key of the decoded variant. Firmware stores one key
table for that check instead of one decoder per key. Each control header uses eight
key bytes and a two-byte sequence number.

A receiver of requests and a receiver of replies treat a key they do not define differently.

| Change | Peer built without it receives a request | Peer built without it receives a reply |
|---|---|---|
| Added variant | Answers `Error::Unsupported`. Every other command works. | Skips the reply as malformed. The request runs into its timeout. |
| Changed payload of a variant | Answers `Error::Unsupported` for that command only. | Skips that reply as malformed. The request runs into its timeout. |
| Renamed variant | Same as a changed payload. | Same as a changed payload. |
| Added code in a code enum | Decodes the code as `Unknown`. No key changes. | Decodes the code as `Unknown`. No key changes. |

Add a reply variant only together with the request that it answers, so a peer built
without it never waits for it. Changing the payload of `Hello`, `Ota` or `Error`
leaves released units without an update path. Keep the released variant and add another.

The [wire test](../../crates/odyssey-protocol/tests/v1_wire.rs) pins the keys of the
`Hello` and `Ota` exchanges and of `Error`, because a host updates released firmware
through them.

Accelerometer and marker reports do not carry RPC headers. Their one-byte message
tags and transfer framing stay compact, including inside dongle relay envelopes.
`DATA_SCHEMA_HASH` is a compile-time postcard-schema key over the compact report
payloads in wire-tag order. `Hello` carries this key once per session.

Decoders reject truncated and trailing bytes rather than supplying absent fields.
Compact report tags and schemas must remain compatible within the advertised protocol
range. Optional features require a capability gate.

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
hash. A reader rejects a missing or mismatched header; protocol changes must
account for that recording boundary as well.

## Encoded byte budgets

The software fixtures in [compact report tests](../../crates/odyssey-protocol/tests/compact_reports.rs)
check these encoded sizes. The IMU fixture uses a timestamp of 1,000,000 µs and a duration of
10,000 µs. Marker coordinates and occupied slots are fixed in the tests. The unit column
includes transfer framing. The relay column also includes the dongle envelope.

| Fixture | Unit transfer (bytes) | Relayed transfer (bytes) |
|---|---|---|
| One IMU report | 31 | 42 |
| Eight IMU reports in one batch | 236 | 249 |
| Dense markers | 50 | 61 |
| Four occupied sparse markers | 21 | 32 |

These sizes exclude USB and BLE link-layer overhead. Sensor transfers carry no RPC header.
The 11-byte RPC header applies to control traffic only. OTA chunks carry at most 220 data
bytes so a worst-case control request fits the 243-byte relay payload budget.
