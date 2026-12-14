# Report streaming

ATS firmware streams sensor measurements as `UnitMsg` values over USB or BLE.
A dongle relays unit transfers without decoding their payloads. The host expands
compact reports before dispatch, so tracking and SDK subscribers receive
individual measurements.

The [device protocol](protocol.md) describes message layout, links, session
start, and the rules for changing the wire contract. This guide describes relay
sizing, report packing, measurement time, and encoded sizes.

## Relay sizing

A relayed payload must fit the dongle's transfer buffer after relay framing.
For that reason, firmware sizes packed reports and OTA chunks to
`MAX_RELAYED_TRANSFER`, even on a direct USB link. The byte budgets come from
the [protocol limits](../../crates/odyssey-protocol/src/v1/limits.rs) and the
[firmware packing target](../../firmware/atslite-common/src/packing.rs).
This shared target is not tuned for direct USB throughput.

## Report packing and measurement time

A sparse marker report records which slots are occupied, as a bitmask, and the
integer coordinates of those slots. The host rejects a report whose mask and
point count disagree. Firmware sends whichever form, dense or sparse, encodes
shorter. An IMU batch keeps each report's timestamp, duration, and float values.
The [report types](../../crates/odyssey-protocol/src/reports.rs) define how the
host expands each form, and the batch limit.

ATS Lite 1, legacy ATS Lite, and VM batch queued IMU reports on direct USB.
Both ATS Lite models also batch them over Bluetooth. The writer does not wait
for more samples before it sends the first report. It joins adjacent IMU
reports up to the batch count and byte limits. The first report that cannot
join starts the next transfer. Marker, impact, and battery reports each use
their own transfer.

The host expands compact forms before
[stream dispatch](../../crates/odyssey-usb/src/device/vm_device/streams.rs).
The tracker uses the measurement times from the device, not the time between
arrivals, so a burst of received messages does not compress their measurement
intervals. Packing cannot restore a report that was dropped before
transmission.

The reporting rate is configurable, but a configured rate does not guarantee
capacity. Queueing, serialization, retransmissions, and controller scheduling
still add delay. To find sustainable rates and end-to-end latency, measure on
hardware with all supported connections and competing traffic present.

## Encoded byte budgets

The software fixtures in the [compact report tests](../../crates/odyssey-protocol/tests/compact_reports.rs)
check these encoded sizes. The IMU fixture uses a timestamp of 1,000,000 µs and
a duration of 10,000 µs. The tests fix the marker coordinates and occupied
slots. The unit column includes transfer framing, and the relay column also
includes the dongle envelope.

| Fixture | Unit transfer (bytes) | Relayed transfer (bytes) |
|---|---|---|
| One IMU report | 31 | 41 |
| Eight IMU reports in one batch | 236 | 248 |
| Dense markers | 50 | 60 |
| Four occupied sparse markers | 21 | 31 |

These sizes exclude USB and BLE link-layer overhead. Sensor transfers carry no
RPC header. The control header (7 bytes on a request or reply, 6 on an event; see
[size limits](protocol.md#size-limits)) applies to control traffic only. OTA chunks
carry at most 220 data bytes so that a worst-case control request fits the
243-byte relay payload budget.
