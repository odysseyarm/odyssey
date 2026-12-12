# Report streaming

ATS firmware streams sensor measurements as `UnitMsg` values over USB or BLE.
A dongle relays unit transfers without decoding their payloads. The host expands
compact reports before dispatch, so tracking and SDK subscribers receive
individual measurements.

The [device protocol](protocol.md) describes message layout, links, session
start, and the rules for changing the wire contract. This guide describes relay
sizing, report packing, measurement time, and encoded sizes.

## Relay sizing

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

ATS Lite 1, legacy ATS Lite, and VM batch queued IMU reports on direct USB.
Both ATS Lite models also batch them over Bluetooth. The writer sends the first
report without waiting for more samples. It joins adjacent IMU reports up to
the batch count and byte limits. The
first report that cannot join starts the next transfer. Marker, impact, and
battery reports each use their own transfer.

The host expands compact forms before
[stream dispatch](../../crates/odyssey-usb/src/device/vm_device/streams.rs).
The tracker uses device measurement times, not arrival spacing. A burst of
received messages therefore does not compress their measurement intervals.
Packing cannot restore a report dropped before transmission.

Reporting rate is configurable, not a capacity guarantee. Queueing,
serialization, retransmissions, and controller scheduling still add delay.
Sustainable rates and end-to-end latency require hardware measurements with
all supported connections and competing traffic present.

## Encoded byte budgets

The software fixtures in [compact report tests](../../crates/odyssey-protocol/tests/compact_reports.rs)
check these encoded sizes. The IMU fixture uses a timestamp of 1,000,000 µs and a duration of
10,000 µs. Marker coordinates and occupied slots are fixed in the tests. The unit column
includes transfer framing. The relay column also includes the dongle envelope.

| Fixture | Unit transfer (bytes) | Relayed transfer (bytes) |
|---|---|---|
| One IMU report | 31 | 41 |
| Eight IMU reports in one batch | 236 | 248 |
| Dense markers | 50 | 60 |
| Four occupied sparse markers | 21 | 31 |

These sizes exclude USB and BLE link-layer overhead. Sensor transfers carry no RPC header.
The 11-byte RPC header applies to control traffic only. OTA chunks carry at most 220 data
bytes so a worst-case control request fits the 243-byte relay payload budget.
