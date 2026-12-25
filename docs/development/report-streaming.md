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
shorter. The [report types](../../crates/odyssey-protocol/src/reports.rs) define
how the host expands each form.

An ATS Lite sends one batch of IMU samples per reporting interval. If earlier
batches still wait in the queue, the writer merges the ones that follow each
other, up to twelve samples. It does not wait for more samples before it sends
a batch. The first batch that cannot merge starts the next transfer. All other
reports each use their own transfer.

The host expands sparse markers before
[stream dispatch](../../crates/odyssey-usb/src/device/vm_device/streams.rs).
The tracker uses the measurement times from the device, not the time between
arrivals, so a burst of received messages does not compress their measurement
intervals. Packing cannot restore a report that was dropped before
transmission.

### Motion samples

ATS Lite1 and legacy ATS Lite send every sample of their IMU, 1000 a second. That
goes for both sensors of an ATS Lite1, the ICM-42688-P and the LSM6DSV320X. At the default rate of 100 Hz, a message carries ten samples. At
50 Hz or less, a message is full before its interval ends, so messages come more
often than the rate asks.

[`ImuBatch`](../../crates/odyssey-protocol/src/imu_batch.rs) gives the time of its
last sample and the time that all samples cover. The samples split that time
evenly. A sample that arrives late starts a new batch.

A sample holds six 16-bit fixed-point values. The unit and the step are part of
the type, and `ImuBatch::reports` converts them to m/s² and rad/s.

| Value | Range | Step | Type |
|---|---|---|---|
| Acceleration | ±16 g | 1/2048 g | `I5F11` |
| Rotation rate | ±2048 °/s | 1/16 °/s | `I12F4` |

The firmware rounds each value and adds the rounding error to the next sample.
The errors cancel when the hub sums the samples, so they do not add up to drift.
Without that, a rate that sits between two steps would be off by the same amount
in every sample.

The hub sums the samples between two camera frames before it updates the tracking
filter. The filter therefore does not run at 1 kHz. Its single-precision
covariance cannot hold the noise that one millisecond adds.

An ATS VM sends one `ImuReport` per interval with the mean that its sensor
measured, as floats.

### Camera frames

A marker report carries the middle of the frame's exposure, on the clock of the
motion sensor. The hub corrects the pose at that time and then applies the
motion since then again, so late frames do not pull the aim back. A frame from
after the latest motion report waits for the next one.

The cameras do not share the motion sensor's clock. The firmware notes when it
reads each motion sample, and [`MotionClock`](../../crates/odyssey-protocol/src/motion_clock.rs)
converts from the chip's clock.

| Tracker | How the firmware knows the time of a frame |
|---|---|
| ATS VM, legacy ATS Lite | It triggers the exposure itself. |
| ATS Lite1 | From the camera's interrupt, less half the exposure and the delay between the exposure and the interrupt. |

The delay on ATS Lite1 has not been measured. The datasheets put it between 2.7 ms,
the time that the camera needs to hand over an image, and one frame interval. The
firmware uses 4.1 ms, the middle. The aim leads or trails a moving tracker by the
difference to the real delay.

The reporting rate is configurable, but a configured rate does not guarantee
capacity. Queueing, serialization, retransmissions, and controller scheduling
still add delay. To find sustainable rates and end-to-end latency, measure on
hardware with all supported connections and competing traffic present.

## Encoded byte budgets

The software fixtures in the [compact report tests](../../crates/odyssey-protocol/tests/compact_reports.rs)
check these encoded sizes. The single IMU report uses a timestamp of
1,000,000 µs and a duration of 10,000 µs. The batches and the marker reports use
the longest timestamp.
A value takes one byte near zero, two from 1/32 g or 4 °/s, and three from 4 g or
512 °/s. The tests fix the marker coordinates and occupied slots. The unit column includes transfer framing, and the relay column also
includes the dongle envelope.

| Fixture | Unit transfer (bytes) | Relayed transfer (bytes) |
|---|---|---|
| One IMU report | 31 | 41 |
| Ten IMU samples, slow motion under 1 g on each axis | 100 | 110 |
| Ten IMU samples at the longest encoding | 191 | 203 |
| Twelve IMU samples at the longest encoding | 227 | 239 |
| Dense markers | 55 | 65 |
| Four occupied sparse markers | 26 | 36 |

These sizes exclude USB and BLE link-layer overhead. Sensor transfers carry no
RPC header. The control header (7 bytes on a request or reply, 6 on an event; see
[size limits](protocol.md#size-limits)) applies to control traffic only. OTA chunks
carry at most 220 data bytes so that a worst-case control request fits the
243-byte relay payload budget.
