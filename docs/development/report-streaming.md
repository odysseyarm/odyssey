# Report streaming

ATS firmware streams sensor measurements as `UnitMsg` values over USB or BLE.
A dongle relays unit transfers without decoding their payloads. The host expands
compact reports before dispatch, so tracking and SDK subscribers receive
individual measurements.

The [device protocol](protocol.md) describes message layout, links, session
start, and the rules for changing the wire contract. This guide describes relay
sizing, report packing, measurement time, and encoded sizes.

## Streams of each link

A host switches each kind of report on with `StreamUpdate`. A tracker keeps these
streams per link, so the hosts on USB and on Bluetooth don't change each other's.
They end with the USB connection or the Bluetooth session.

A dongle keeps its Bluetooth session when the computer goes to sleep or Odyssey is
closed. So it ends the session itself once the computer has taken no report for 10
seconds, and connects again without streams. A tracker without streams turns itself
off after [15 minutes](../../firmware/tracker-link/src/unused.rs).

The tracker measures and sends for one host at a time. USB gets the reports once its
host has switched a stream on, and keeps them until the cable comes out. Otherwise
Bluetooth gets them. So a tracker can charge from a computer while another one plays
over Bluetooth. When the cable comes out, the host on Bluetooth gets its reports
without asking again. USB also keeps them while its host has all streams off, because
the hub stops them for a moment to change settings.

`GetTransportMode` still answers USB as soon as a USB host has the tracker configured.
Hosts ask over the cable before they switch streams on.

The [firmware](../../firmware/donger-common/src/streams.rs) used to share one set
between both links. The hub still allows for that: it never stops all streams on a new
Bluetooth link, and drops a link without switching its streams off one by one.

## Relay sizing

A relayed payload must fit the dongle's transfer buffer after relay framing.
For that reason, firmware sizes packed reports and OTA chunks to
`MAX_RELAYED_TRANSFER`, even on a direct USB link. The byte budgets come from
the [protocol limits](../../crates/odyssey-protocol/src/v1/limits.rs) and the
[firmware packing target](../../firmware/tracker-link/src/packing.rs).
This shared target is not tuned for direct USB throughput.

## Report packing and measurement time

A sparse marker report records which slots are occupied, as a bitmask, and the
integer coordinates of those slots. The host rejects a report whose mask and
point count disagree. Firmware sends whichever form, dense or sparse, encodes
shorter. The [report types](../../crates/odyssey-protocol/src/reports.rs) define
how the host expands each form.

The hub can only use a camera frame once it has the motion up to that frame. So a
tracker sends each frame together with the motion since its last message, in one
transfer. Motion that no frame takes along goes out once it fills a message.

If the link falls behind, reports wait in a queue. The writer then fills each
transfer with as many of them as fit, in order, and never waits for more. Batches
of motion that follow each other directly become one batch, up to twelve samples.
The first report that does not fit starts the next transfer.

When that queue is full, the tracker drops the oldest camera frame or motion in it,
so the hub gets the present sooner once the link recovers. It never drops an impact
for them. Over Bluetooth the [queue](../../firmware/report-queue/src/lib.rs) holds
six frames with their motion, 33 ms at 180 frames a second. The radio holds up to
six more packets behind it, which it cannot take back.

A dongle and a tracker talk every 2.5 ms, so a frame waits at most that long for its
turn when nothing is ahead of it and no accessory is due. With older firmware on one
of the two, they talk every 7.5 ms. A shorter interval does not make the queue
shorter, because it is there for the time in which nothing gets through. The
[dongle's README](../../firmware/dongle-fw/README.md#radio-time) explains how the
links share the radio.

The host also keeps the newest reports when a part of the hub reads them too
slowly. It holds up to 128 transfers for each reader, drops the oldest, and logs
how many were lost once the reader has caught up.

The host expands sparse markers before
[stream dispatch](../../crates/odyssey-usb/src/device/vm_device/streams.rs).
The tracker uses the measurement times from the device, not the time between
arrivals, so a burst of received messages does not compress their measurement
intervals. Packing cannot restore a report that was dropped before
transmission.

### Motion samples

Trackers send every sample of their IMU. A message holds up to twelve samples. It
goes out with the next camera frame, or as soon as it is full.

| Tracker | IMU | Samples a second | Time that a full message covers |
|---|---|---|---|
| ATS Lite1 | ICM-42688-P or LSM6DSV320X | 1000 | 12 ms |
| Legacy ATS Lite | ICM-42688-P | 1000 | 12 ms |
| ATS VM | BMI270 | 800 | 15 ms |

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

### Camera frames

A marker report carries the middle of the frame's exposure, on the clock of the
motion sensor. The hub corrects the pose at that time and then applies the
motion since then again, so late frames do not pull the aim back. The motion that
comes with a frame normally reaches past the time of the frame. If it does not,
the frame waits for the next motion. If motion stops coming, the hub keeps using
frames and estimates the motion between them for up to 100 ms.

`VmDevice::stream_reports` gives the hub the reports of one transfer together and
in order. Motion and the frame after it thus make one tracking event for apps, and
not a second one for the same time once the frame has corrected the aim.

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
difference to the real delay. The constant should come from a recording instead:
[Measure the camera delay](../tools/tracking-regression.md#measure-the-camera-delay)
describes how to get it.

Queueing, serialization, retransmissions, and controller scheduling add delay. To
find the end-to-end latency, measure on hardware with all supported connections and
competing traffic present.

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
| Twelve IMU samples, slow motion under 1 g on each axis | 118 | 128 |
| Twelve IMU samples at the longest encoding | 227 | 239 |
| Dense markers | 55 | 65 |
| Four occupied sparse markers | 26 | 36 |
| Six IMU samples in slow motion, with four occupied sparse markers | 90 | 100 |
| Six IMU samples at the longest encoding, with four occupied sparse markers | 144 | 156 |

These sizes exclude USB and BLE link-layer overhead. Sensor transfers carry no
RPC header. The control header (7 bytes on a request or reply, 6 on an event; see
[size limits](protocol.md#size-limits)) applies to control traffic only. OTA chunks
carry at most 220 data bytes so that a worst-case control request fits the
243-byte relay payload budget.
