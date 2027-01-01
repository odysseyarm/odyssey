# Device protocol

A host sends control requests to a tracker, dongle, or marker board. Each
request gets one reply. Trackers also stream sensor reports. Firmware updates
use a shared OTA protocol that can run without a compatible control version.

## Protocol at a glance

| Topic | Rule |
|---|---|
| Session start | The host sends [`Hello`](#session-start) first, and each peer advertises its protocol version. The host checks the device's compatibility family and, on tracker streams, the report layout. |
| Control traffic | A request and its successful reply carry the same endpoint key and request ID in a postcard-rpc header. An event carries the key of its topic. If a device can read the request ID of a request that it does not support, it answers with `Error::Unsupported`. |
| Report traffic | Trackers stream measurements on a separate data channel. Each report has a one-byte tag and no RPC header. |
| Wireless update | `Hello` advertises the OTA revision. An authorized link can carry OTA even when the peers are in different compatibility families. Desktop uses this for marker boards. |
| Transfer | One USB transfer, one BLE SDU, or one relayed buffer carries one length-prefixed message, or several reports one after the other. A sender never splits a message over two transfers. |
| Encoding | [Postcard](https://postcard.jamesmunns.com/wire-format) encodes lengths, report tags, and message bodies. The postcard-rpc header has its own fixed layout. |
| Version | Trackers, dongles, and marker boards each have their own [protocol version](#protocol-versions). All of them use the `v1` wire family. |

The [protocol module](../../crates/odyssey-protocol/src/v1/mod.rs) defines the types.

## Message layout

```text
transfer:         length │ message
with a frame:     length │ ImuBatch │ length │ markers

control message:  format (1 byte) │ key (4 bytes) │ sequence (1 or 2 bytes) │ payload
data message:     tag (1 byte) │ measurement
```

The length is a postcard `u16`. It occupies one byte below 128 and two bytes from
128 upward. It counts the bytes of the message that follows. Readers check that
the message ends inside the transfer, and can skip single messages in
concatenated input.

The channel that a transfer arrives on selects its decoder. No byte of a message
says whether it is a control message or a report. [Links](#links) lists the
channels of each link.

| Channel | Direction | Messages |
|---|---|---|
| Control | Host to tracker | Requests |
| Control | Tracker to host | Replies, and the events `PairingResult`, `ImageStatus`, `ImageChunk`, `ImageObject`, and `Vendor` |
| Data | Tracker to host | Reports with tags 0 to 7 |
| Control | Host to dongle | Requests and `Relay` |
| Control | Dongle to host | Replies, the events `DevicesChanged`, `PairingResult`, `AccessoryCompletion`, and `AccessoryEvent`, and each `Relay` of a control transfer |
| Data | Dongle to host | Each `Relay` of a data transfer, with no header |

The first seven report tags are `MarkersReport`, `SparseMarkersReport`, `ImuReport`,
`ImuBatch`, `ImpactReport`, `BatteryReport`, and `LegacyCombinedMarkersReport`,
in that order. Trackers send motion as `ImuBatch`, which
[Motion samples](report-streaming.md#motion-samples) describes. `ImuReport` stays
for recordings from before that.

An ATS Lite1 sends `SpotsReport` (tag 7) only when the host enables
`Stream::Spots` (stream 4). The report carries the exposure, gain, and up to
16 detections from one frame in object mode. The sensor reports the area in
pixels and a roundness flag, not the outline of each spot. The seven standard
report keys and the schema hash exclude this optional diagnostic stream.
ATS Vision Tool shows exposure and gain in the tracking canvas when it
receives these reports. Hover over a spot to see its sensor coordinates,
pixel area, mean brightness, and roundness. Without spot reports, the tool
draws markers and shows coordinates only for the hovered marker.

On an ATS Lite1, `ReadRegister` on port `Wf`, bank `0xff`, returns the
configured exposure at `0x67` and gain at `0x68`. The same addresses on
port `Nf`, bank 0, return live values. Apply changes the configuration in
memory. `FlashSettings` saves it across restarts. The tracker sets bit 7 of
`0x67` in every write, which keeps the camera's frame subtraction off.

In ATS Vision Tool, the **Config** window offers experimental **Auto exposure**
on supported ATS Lite1 firmware. It defaults to off. **Apply** enables it for
the current session, and **Save** saves the selection across restarts.
Disabling it restores the configured exposure and gain. Exposure adjustments
can cause tracking stutters.

Hosts discover `GetAutoExposure` and `SetAutoExposure` through
`SupportedEndpoints`. These endpoints do not change the existing register
or configuration endpoint keys.

The adaptive controller uses the configured light threshold (`0x6d`) and
object area bounds (`0x6e`–`0x71`). With a marker hint, it measures the matched
spots and estimates how their area changes with exposure and gain. The
sensor reports an object's mean brightness, not its peak pixel value, so the
controller uses brightness as a guard rather than an absolute measurement.
It leaves a margin inside the detection bounds to avoid frequent changes.
An exposure write briefly pauses object reports while the sensor enters Idle.

The hub's brightness hint estimates relative light at the tracker from the
calibrated marker power and distance. It can suggest a jump when the next
pattern is out of band, but it does not replace live feedback. No recording
is required. The controller cannot recover markers outside the sensor's
exposure range or distinguish a fully obscured pattern from an empty frame.

`GetShotDetectionModes` returns every shot detection mode that the tracker has,
and the one it uses. `SetShotDetectionMode` chooses one, and `FlashSettings`
saves the choice across restarts. In `Threshold`, the default, an impact above
`ImpactThreshold` is a shot, unless it comes within `SuppressMs` of the last
one. In `Smart`, the tracker decides itself, and those two values have no
effect. An `ImpactReport` then arrives a little later, but its timestamp is
still the time of the shot. Firmware without these commands answers
`Error::Unsupported` and has only the threshold.

A mode is what users choose, not the technique behind it. To replace the
technique behind `Smart`, keep its code: hosts and saved choices then go on
working. To let users choose a new technique beside it, add a mode. Trackers can
differ in the modes they have, and an older host shows only those it knows.
Detection that runs on the computer needs no mode here. The host turns the
`Impact` stream off and uses the motion samples, which arrive at the full rate.

A request and its reply carry a 2-byte request ID as the sequence number. The
request ID is never 0. An event is a postcard-rpc topic. It carries the key of
its topic and a 1-byte sequence number of 0. A `Relay` on a control channel is
a topic as well.

## Worked examples

The [wire test](../../crates/odyssey-protocol/tests/v1_wire.rs) checks every
listing in this section against the encoder.

### Control request

The host reads the name of a tracker with request ID 300.

```text
08                       length: 8 bytes follow
90                       format: 4-byte key, 2-byte request ID
fc 96 67 90              key of Request::ReadProp
2c 01                    request ID 300, low byte first
02                       PropId::Name
```

### Control reply

The tracker answers under the same endpoint key and request ID. Its name is `ody`.

```text
0c                       length: 12 bytes follow
90                       format: 4-byte key, 2-byte request ID
fc 96 67 90              key of Request::ReadProp
2c 01                    request ID 300
02                       Prop::Name
03 6f 64 79              3 bytes of text: "ody"
```

### Refusal

A tracker that cannot serve the request answers with an error code. Every
refusal uses the key of `Error`.

```text
08                       length: 8 bytes follow
90                       format: 4-byte key, 2-byte request ID
58 55 05 85              key of Error
2c 01                    request ID 300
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

A dongle wraps a data transfer from tracker `01 02 03 04 05 06` and sends it on
its own data channel. The dongle does not decode the inner bytes. A relayed
control transfer has the same body after a header that carries the key of
`Relay`.

```text
0d                       length: 13 bytes follow
06 01 02 03 04 05 06     6-byte tracker UUID
01                       Channel::Data
04                       4 bytes of tracker transfer follow
03 04 ac 02              the report transfer, unchanged
```

## Command keys

An endpoint key is an 8-byte hash computed at compile time. A message carries
its 4-byte postcard-rpc `Key4` form, which XORs each pair of hash bytes. The
hash covers a path, such as `odyssey/Request/ReadProp`, and the postcard-schema
tuple of the request and success payloads. `ReadProp` hashes `(PropId, Prop)`,
and a command with no input or output uses `()` for that side. The tuple defines
the key, not the bytes sent. Each message carries only its own payload.

The receiver looks up the key before decoding the payload. Neither the Rust
command enum's tag nor a `Result` or response enum tag goes on the wire. A
refusal carries the key of `Error` at `odyssey/Error` and encodes the error code
alone.

Changing either payload schema changes the key. A firmware build that does not
recognize the key refuses the request before running the handler. This holds
even when only the reply schema changed. The host matches a successful reply
against the request ID and the expected endpoint key.

Keys cannot detect a change of meaning that leaves the schema intact. Use a new
endpoint path or compatibility family for an incompatible change of meaning.

### Endpoint discovery

After `Hello`, a host can ask a tracker or dongle for `SupportedEndpoints`.
The reply lists the four-byte command keys that the firmware implements.
The host compares each key with its own before offering the operation.
A missing key means the command is absent or its schema differs. The list
does not grant permission or replace the hardware capability checks.

If the device answers `Error::Unsupported` to discovery itself, the host
does not know which commands it supports. It uses the capability bits and
handles refusals on individual requests. Discovery is not a prerequisite
for recovery or OTA.

The hub caches a tracker's reply for the life of the link. When USB carries
commands and Bluetooth carries reports, Desktop uses the USB link for
renaming and camera settings, and the Bluetooth link for calibration, Zero,
and battery status. A report key describes a layout, not a tracker. Desktop
uses the serial from `Hello` to distinguish trackers with the same name.

### Event and endpoint keys

An event key hashes its topic path, such as `odyssey/UnitMsg/PairingResult`,
and the schema of its payload. A receiver skips an event whose key it does not
define.

The [RPC module](../../crates/odyssey-protocol/src/v1/rpc.rs) lists every
endpoint and every topic with an explicit wire path. Renaming a Rust variant
does not rename its endpoint or topic. Senders always write a 4-byte key. The
module also defines a postcard-rpc `Endpoint` marker type for each endpoint and
a `Topic` marker type for each event. Both key constants of an `Endpoint` hold
the one endpoint key.

A receiver that serves one endpoint decodes it through its marker type and
links no other decoder. The marker board reads `Hello` this way. A dongle reads
only the keys of the tracker transfers that it relays.

### Code enums

`PropId`, `ConfigId`, `Error`, `DeviceKind`, and the other code enums are numeric
codes without payloads. The [`code_enums` macro](../../crates/odyssey-protocol/src/v1/macros.rs)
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
| Control header layout, key hash, and the `Endpoint` and `Topic` traits | [postcard-rpc](https://docs.rs/postcard-rpc/0.12.1/postcard_rpc/header/index.html) |
| Length prefixes and the choice of decoder by channel | Odyssey [frame reader and writer](../../crates/odyssey-protocol/src/v1/frame.rs) |
| Report tags and the report schema hash | Odyssey |
| Dispatch, links, and the dongle relay | Odyssey |

Odyssey uses the postcard-rpc header, key hash, and marker traits, not its
client, server, or runtime schema discovery. The endpoint key combines both
schemas. Odyssey routes tracker transfers through a dongle.

A postcard-rpc topic carries a one-way message with no RPC reply. Odyssey events
are topics. Odyssey sends sensor reports in its own compact format instead of
using postcard-rpc topics. `Hello` is a control request with a reply.

Reports stay outside postcard-rpc because of their size. A report tag is 1 byte.
The control header that Odyssey writes is 7 bytes, and the smallest header that
postcard-rpc defines is 3 bytes. That smallest header holds a 1-byte key, which
keeps 8 bits of the schema hash. One IMU report is 31 bytes with its tag and
length, as the [encoded byte budgets](report-streaming.md#encoded-byte-budgets) show.
`Hello` compares the report layout once per session instead.

## Links

| Link | Control channel | Data channel |
|---|---|---|
| Direct USB | Bulk OUT endpoint `0x01` for requests, and bulk IN endpoint `0x81` for replies and events | Bulk IN endpoint `0x82` |
| BLE | Control L2CAP channel | Data L2CAP channel |
| Dongle relay | `Relay` with `Channel::Control` on the dongle's control channel | `Relay` with `Channel::Data` on the dongle's data channel |

BLE uses two channels so that queued reports cannot fill the control queue.
Trackers and the dongle use a separate writer for each USB bulk IN endpoint.
If the host stops reading reports, the control writer can still send replies.
Legacy trackers discard queued USB replies when the connection ends.
The dongle also discards queued relay transfers from that connection.
The host sends unit requests on the control channel only.
Units use bulk USB requests. The dongle also accepts requests addressed to
itself through EP0. Dongle events and relayed control transfers arrive on its
control bulk IN endpoint. Relayed reports arrive on its data bulk IN endpoint.
The [dongle protocol](../../crates/odyssey-protocol/src/v1/dongle.rs) defines those messages.

Every link uses the shared [frame reader and writer](../../crates/odyssey-protocol/src/v1/frame.rs).
[Report streaming](report-streaming.md) describes relay sizing and report packing.

`VmConnectionInfo::open` accepts an optional hardware UUID. The hub can
discover the UUID from `Hello` or check it against a known identity without
changing stream subscriptions. A Bluetooth link address can differ from
the UUID that identifies the tracker across connections.

## Session start

`Hello` is the first exchange on each link. It runs as follows:

1. On USB, the host reads the interface format generation before it sends
   protocol bytes.
2. The host sends `Request::Hello` with the `[major, minor, patch]` version that it
   speaks with this kind of device. A dongle is the host of its marker boards.
3. The device replies with `Response::Hello`.
4. The host checks the reply. It then enters `Ready`, keeps the link for
   updates only, or reports why the link cannot be used.

To a tracker behind a dongle or on Bluetooth, the host sends `Hello` up to three
times, two seconds apart, because the first message can get lost. A tracker
answers a repeated `Hello` like the first.

| `Hello` reply field | Content |
|---|---|
| `kind` | Device type: tracker, dongle, or marker board. |
| `product_id`, `serial` | USB product ID and hardware UUID. |
| `firmware_version` | Identity of the running firmware, including its release channel and build details. |
| `protocol` | Protocol version of the device. It counts for this `kind` only. |
| `data_schema_hash` | `DATA_SCHEMA_HASH` of the device build. |
| `capabilities` | One bit per optional feature. |
| `ota_revision` | OTA wire revision available on the link, or zero when OTA is unavailable. A dongle advertises the revision that its relay supports. |
| `bootloader_version`, `netcore_version` | Identities of the installed stage2 bootloader and network core. The host uses them to select update images, including on an update-only link. |
| `max_message` | Largest transfer in bytes that the device accepts on this link. |
| `extensions` | Records of one tag byte, one length byte, and the value, at most 32 bytes in total. A receiver skips a tag that it does not define. Data that a release adds to `Hello` goes here, so the `Hello` key stays the same. |

[`FirmwareVersion`](../../crates/odyssey-protocol/src/firmware_version.rs) encodes
each firmware identity in `Hello` and `ReadProp`. The first byte identifies the
release channel, and the fields after it depend on the channel. Major, minor,
and patch are three unsigned Postcard varints.

| First byte | Channel | Fields after the first byte |
|---|---|---|
| 0 | `Unknown` | None |
| 1 | Stable | Major, minor, and patch |
| 2 | Nightly | Major, minor, and patch, then the UTC build date and time as integers and the commit as six bytes |
| 3 | Dev | Major, minor, and patch, then an optional six-byte commit and a dirty flag |

For example, Stable `1.2.3` encodes as `01 01 02 03`. A Nightly identity looks
like `0.1.26-nightly.20261210.t103752.gf6829a8826cc`.

Each peer checks that the other's version is in the same compatibility family as
its own version for this kind of device. `v1` names the wire format. It does not
mean protocol SemVer 1.0.0 or implementation maturity.

| Check | Required behavior |
|---|---|
| USB format generation | Keyed control with structured firmware identities uses format byte 1. For format 0, Desktop skips `Hello` and routes the device to USB update or provisioning. A newer format requires a Desktop update. |
| Same compatibility family | Allow normal control. Check the report schema hash on tracker streams only. |
| Different compatibility family | An older tracker needs an update over USB. An older dongle stays open as `UpdateOnly` if it supports the OTA revision, because marker boards get their updates through it. Otherwise the host reports `UpdateRequired`. For newer firmware it reports `DesktopUpdateRequired`. |
| Missing relayed or BLE `Hello` | Use USB DFU rather than guessing the protocol, once no `Hello` was answered. This includes marker boards without the Hello characteristic. A tracker's link that closes before the reply is a failed connection to try again, not a missing `Hello`. |
| Capability bits | Gate optional features even when the versions are compatible. |
| Same-family data-schema mismatch | Check individual report keys before decoding reports. Control stays available. |
| Peer message limit | Never send a transfer larger than the limit that the peer advertises. |

`DATA_SCHEMA_HASH` is a compile-time postcard-schema key over the seven report
payloads in wire-tag order. When the hash matches, all seven layouts agree.
Otherwise the host checks the tracker's `Hello` extension with tag 1. Its
28-byte value contains seven four-byte report keys in wire-tag order. A
missing or invalid extension cannot establish compatibility. The receiver
skips incompatible reports before decoding their payloads. The hub sets
`DeviceGate::SchemaMismatch` when any marker report that the tracker's product
sends is incompatible. ATS Lite1 sends tags 0 and 1, choosing the shorter form
for each frame. ATS VM and ATS Lite send tag 6. Other compatible reports keep
streaming under that gate.
`Hello` has its own key, so changes to other commands do not change it.

### Protocol versions

[`version.rs`](../../crates/odyssey-protocol/src/version.rs) has one version for
each kind of device. Raise only the version of the devices whose messages change,
because the other kinds then work without an update. A version is separate from the
firmware identity and has no development suffix.

Dongles and marker boards don't share a version. A dongle has many more messages
than a board, and a break in them, such as another `MAX_DEVICES`, doesn't concern
boards.

If you raise the version of marker boards, also raise the version of dongles. A
dongle does the session start with its boards itself, so an older one can't use a
newer board. Its own version makes Desktop ask for the update of the dongle.

### Version pairs

Stable versions share a family when their major versions match. Before
protocol 1.0, both the major and minor versions must match. For `0.0.x`, all
three components must match.

| Desktop and firmware | Result |
|---|---|
| Same family, such as `0.7.0` and `0.7.1`, or `1.2.0` and `1.3.0` | `Ready`. Each endpoint still requires a matching key. |
| Older tracker, different family | `DfuOnly`, which carries the `Hello`. The hub lists the tracker with `DeviceGate::UpdateRequired`. Update it over USB. |
| Older dongle, different family, supported OTA | `UpdateOnly`. The dongle lists its tracker and updates marker boards. Everything else waits until its own update over USB. |
| Older dongle, different family, no supported OTA | `UpdateRequired`. Update it over USB. |
| Same-family tracker behind an older dongle | `DongleUpdateRequired`. The hub lists the tracker with `DeviceGate::DongleUpdateRequired`. The dongle needs the update, not the tracker. |
| Newer device, different family | `DesktopUpdateRequired`. Update Desktop first. |

The hub exposes compatibility outcomes through `Device.gate` and the
`control`, `dfu`, and `events_connected` fields. SDK clients must preserve those
gates and treat an unrecognized gate value as a sign that the client needs an
update.
Firmware pack requirements such as bootloader floors are separate
[update checks](../../firmware/releases.md#pack-manifest-schema).

## Firmware updates

The [OTA codec](../../crates/odyssey-protocol/src/ota.rs) defines the request and
status bytes for trackers and marker boards. Trackers carry those bytes in
`Request::Ota` and `Response::Ota` over their control link. Marker boards carry
them over their OTA GATT characteristic. Control requests use an acknowledged
write followed by a status read. For image data, the host keeps up to four
writes without response in flight. The marker sends a status notification for
each chunk. The host checks each offset in order before it sends another chunk.

Desktop updates trackers only over USB. A tracker whose application advertises
`NrfDfu` receives image data as [nRF DFU data objects](#nrf-dfu-data-objects).
Any other tracker, including one reached through a dongle or running firmware
without `NrfDfu`, updates through USB DFU recovery. The hub still answers
`Data` frames, which marker boards use.

On a dongle link, `MarkerOta` returns no status when it queues a data write.
An empty frame asks for the oldest outstanding notification. A missing or
unexpected receipt fails the transfer. The host never commits on queueing alone.

The status is 9 bytes:

| Byte | Field |
|---|---|
| 0 | OTA revision, currently 1 |
| 1 | Error code |
| 2 | Application slot |
| 3 | Supported images in bits 0 to 2, staged images in bits 3 to 5 |
| 4 | Image being received: 0 none, 1 application, 2 network core, 3 bootloader |
| 5 to 8 | Byte offset, little endian |

The status does not name the running firmware or network core. The host reads
those from `Hello`, which it repeats on every reconnect, or from
`ReadProp(NetCoreVersion)`.

Trackers take at most 220 data bytes per frame. A marker link takes one GATT
write per frame, so its limit is the negotiated ATT MTU minus 3 bytes, capped at
the 225-byte tracker frame. The marker board reports that limit in its `Hello`,
and it is 20 bytes at the default 23-byte MTU. The host sends 4-byte-aligned
data chunks that fit the limit, which is 12 bytes at the default MTU.
Existing link authorization and image checks apply in update-only sessions.

The OTA revision is independent of the control version. Keep the baseline OTA
requests, replies, and discovery exchange readable across control breaks.
Marker discovery and reconnect through the dongle also depend on the baseline
`Accessory` request, completion, and discovery event layouts. Keep those
layouts stable across control breaks. Put additional accessory commands on
independent endpoints instead of adding variants to the baseline command.

Desktop can then update older firmware without decoding its settings or sensor
reports. USB remains the recovery path and is required for dongle firmware and
tracker bootloader updates.

### nRF DFU data objects

Desktop sends one object per hub call. The hub uses the
[nRF DFU data object format](https://github.com/NordicSemiconductor/Android-DFU-Library/blob/main/lib/dfu/src/main/java/no/nordicsemi/android/dfu/SecureDfuImpl.java)
between Odyssey `Begin` and `Commit`. This endpoint runs in the application
over USB bulk. It does not use the USB DFU class or change the recovery path.
Nordic calls the protocol Secure DFU when an init packet signs the image. This
endpoint carries no init packet yet.

The first byte of `Request::NrfDfu` selects the control point (`0`) or packet
(`1`). The remaining bytes are the characteristic value. `Response::NrfDfu`
carries a control point notification with the ID of the write that caused it.

1. The hub sets the packet receipt interval to eight at the start of each image.
2. The hub selects the data object type and checks the offset. It creates an
   object of up to 4096 bytes, the size of one nRF5340 flash page.
3. The hub writes packets of up to 220 bytes without an offset header. The
   tracker counts packets from each Create and returns a receipt every eight
   packets. Each receipt covers the byte count and CRC-32 from the start of
   the image, including earlier objects.
4. The hub requests a checksum at the end of each object, even when the final
   packet triggered a receipt. It executes the object only if both the offset
   and CRC match. A failed check stops the update.
5. After the last Execute, the host checks the staged image with `Query`
   before it can commit the update.

The [codec](../../crates/odyssey-protocol/src/ota/nrf_dfu.rs) defines the
packet and object limits. The receipt interval is a host choice. USB throughput
has not been measured on hardware.

The receiver accepts separate control point and packet writes without a USB
header. A BLE service could pass characteristic values to those same handlers.
Nordic phone apps also require a DFU service, a compatible ZIP package, and
command object handling for the init packet. Odyssey uses its own manifest,
image selection, and trial confirmation. CRC-32 detects corruption but does
not authenticate firmware.

Signed images fit the same exchange. The host would send a signed init packet
as a command object (type `1`) before the data objects. The receiver answers
that type with `INVALID_OBJECT` today. The receiver already hashes the staged
image with SHA-256 from flash readback, so `Commit` could compare that digest
with the one in the verified init packet. A signature larger than 220 bytes
spans several packets of one command object.

## Receiver behavior

A receiver decodes each message within its declared length. It rejects truncated
bytes and trailing bytes instead of supplying absent fields.

| Input | Result |
|---|---|
| Length that is zero, broken, or longer than the rest of the transfer | The reader stops. The next message boundary cannot be established, so the rest of the transfer is lost. |
| Message longer than `MAX_MESSAGE` | The message is skipped. |
| Report tag or event key that the receiver does not define | The message is skipped. |
| Known report tag or event key with a payload that does not decode, or with leftover bytes | The message is skipped. |
| Message on a channel that does not carry its kind, such as a report on the control channel | The message is skipped. |
| Request with a key that the device does not define, or with an undecodable body | The device answers `Error::Unsupported` under the request ID. |
| Request with an unreadable header or request ID 0 | The message is skipped. No reply follows. |
| Reply with an unknown or wrong endpoint key, or an undecodable body | If the host can read the request ID, it fails the pending request. Otherwise it skips the message. |
| Code in a code enum that the receiver does not list | The value decodes as `Unknown`. |

A skipped message does not hide the messages after it in the same transfer. Only a
broken length loses the rest of the transfer.

## Change the protocol

Enum order does not affect endpoint keys, event keys, or payload bytes. The one
exception is the report tags, which follow the order of the first seven
variants of `UnitMsg`.

| Goal | Change | Effect on a peer built without it |
|---|---|---|
| Add a command | Add its variant and list the endpoint in the [RPC module](../../crates/odyssey-protocol/src/v1/rpc.rs). | The device answers `Error::Unsupported` for that command. Other commands are unaffected. |
| Change a request or success payload | Update the endpoint schema. Keep the existing endpoint alongside its replacement only if deployed peers still need it. | The old key cannot invoke a handler that expects a different request or reply schema. |
| Add a variant that carries data to an enum inside an existing command | Treat it as a schema change for every endpoint that uses that type. | The enclosing endpoint key changes even for requests that do not use the new variant. |
| Change meaning without changing layout | Use a different endpoint path, or move the [version](#protocol-versions) of each device that uses the endpoint to a new family if normal traffic must stop. | The old keys cannot invoke the incompatible endpoint. |
| Retire a command | Remove its endpoint entry and handler. | The device answers `Error::Unsupported` for that command. No other endpoint changes. |
| Add a value to a code enum such as `Error` or `PropId` | Add the code. | The peer decodes it as `Unknown`. No key changes. |
| Add an event | Add its variant and list the topic in the [RPC module](../../crates/odyssey-protocol/src/v1/rpc.rs). | The peer skips the unknown key. |
| Change an event payload | Update the topic schema. | The peer skips the event under its changed key. |
| Add an optional feature | Add a capability bit and gate the feature on it. | The host leaves the feature off. |
| Change a report incompatibly | Move the version of trackers to a new family. | Normal traffic stops between those families. If a build changes a report without the version change, `DATA_SCHEMA_HASH` still guards report streams. |
| Change the bootstrap incompatibly | Change the USB format generation. | The host rejects the device before decoding. |

A compatible patch bump in `0.x` (except `0.0.x`), or a compatible minor or
patch bump after 1.0, does not require a peer update. An incompatible change to
one keyed endpoint does not have to block a connection if the peers can
continue without that operation.

The schema hash does not encode the capacity of a bounded sequence. Sending
more entries than a released receiver can store is an incompatible change even
if the key or report hash stays the same. This includes the twelve-sample wire
limit of `ImuBatch`, and `MAX_DEVICES`, the number of trackers a dongle holds.

The schema hash also does not encode the scale of a fixed-point value. The
fields of `ImuSample` name their unit, and a field name is part of the schema.
To change a step size, move the version of trackers to a new family.

The schema hash also does not encode where a list item ends. If the last field
of an item moves to the message that holds the list, right behind the list, the
key stays the same but the bytes change: two items `a b a b` become `a a b`. The
peers then read wrong values without an error. The same goes for the last field
of an optional struct, or of the last variant of an enum. Give the moved field
another name, which changes the key, or move the version of each device that uses
the message to a new family.

Put data that decides whether a device gets an update in `Hello`. The
`ReadProp` key hashes the whole `Prop` enum, so a device from another
compatibility family refuses `ReadProp`. Once a release ships `Hello`, its
fields stay fixed, and new data of this kind goes into a new tag in
`extensions`. A tag never changes its meaning or value layout. The 32-byte
capacity also stays fixed, because the key does not encode it.

Put other device data in a property that the host reads with `ReadProp`. An
older device refuses an unknown `PropId`, and the host treats that refusal as
"not available".

Change `ota_revision` only when the OTA wire format changes. The host offers an
update only to a device whose `ota_revision` equals its own
`OTA_PROTOCOL_REVISION`. A new revision therefore requires a host that accepts
both revisions, or a USB update for older devices.

Keep the `Hello`, `Error`, and baseline OTA layouts and keys stable across
control breaks. The dongle relay envelope must still carry the update
exchange. Released trackers and marker boards that predate the Hello
exchange use USB DFU without sending any `v1` messages. Dongles with a DFU
runtime interface can enter DFU over USB. Dongles without that interface,
including `0.1.14`, require physical entry into factory DFU and
[dongle setup](../../firmware/dongle-fw/README.md#set-up-the-dongle).

### When the wire snapshot changes

The [wire snapshot](../../crates/odyssey-protocol/src/wire_snapshot/snapshot.txt)
lists every endpoint and event with its key, an example of every message and
variant, the numbers of the codes, the most items that each list holds, and the
size limits. Its test fails when any of them changes, even if the change was in a
type that another command also uses. Write the snapshot again and read its diff:

```sh
UPDATE_EXPECT=1 cargo test --locked --offline -p odyssey-protocol --features schema wire_snapshot
git diff crates/odyssey-protocol/src/wire_snapshot
```

Each hunk of the diff starts with the title of its part, which names the devices
and apps that it affects. Every part has its own [version](#protocol-versions), so
a change in two parts can need two new versions. Commit the snapshot once every
difference has its answer here:

| Difference | Effect on released devices and apps | What to do |
|---|---|---|
| New lines only | They refuse the command or skip the event. | Make sure that the new side works without it. |
| A key or a report fingerprint, with its lines | They refuse that command, or skip that event or report. The rest works. | Make sure that both sides work without it. Otherwise keep the old endpoint next to the new one, or move the version of the part to a new family. |
| An example, the size of a list, or a limit, but not the key above it | They read wrong values, or can't read the message. No check stops them. | Undo it, or move the version of the part to a new family. |
| The number of a code or a byte | They take it for another one. | Undo it. A new code gets a new number. |
| Lines that peers of every version use to update | Nobody can update them over this link. | Undo it. |

### Run the checks

```sh
cargo test --locked --offline -p odyssey-protocol --features schema
```

The [wire tests](../../crates/odyssey-protocol/tests/v1_wire.rs) check the
framing, the size limits, and what a peer does with bytes that it can't read. The
[schema evolution test](../../crates/odyssey-protocol/tests/schema_evolution.rs)
checks that a changed control schema cannot dispatch as an existing command.

Host tests cover decoding, encoding, reconstruction, ordering, and packing
bounds. They do not run firmware loops, and they do not establish radio
latency, USB throughput, or update recovery.

To show that a new version of trackers leaves dongles and marker boards working,
run the simulator tests with that version. CI does the same:

```sh
cargo test --locked --offline -p odyssey-usb -p odyssey-sim -p odyssey-hub-server --lib \
  --features odyssey-hub-server/sim,odyssey-protocol/next-tracker-protocol
```

A tracking recording's header records the protocol version of trackers and the
data-schema hash. A reader accepts only a recording that has the same version
and the same data-schema hash, because the recorded settings and reports
have the layout of that version.

## Size limits

The [protocol limits](../../crates/odyssey-protocol/src/v1/limits.rs) and the
[OTA types](../../crates/odyssey-protocol/src/v1/ota.rs) hold these constants.

| Limit | Bytes | Constant |
|---|---|---|
| Largest message | 264 | `MAX_MESSAGE` |
| Largest tracker transfer that a dongle relays | 243 | `MAX_RELAYED_TRANSFER` |
| Largest framed `Hello` reply | 178 | `MAX_HELLO_TRANSFER` |
| Largest transfer that a dongle sends | 261 | `DONGLE_TX` |
| Largest OTA data chunk | 220 | `MAX_OTA_DATA` |
| Header before a request or result | 7 | 1 format byte, the 4-byte key, and the 2-byte request ID |
| Header before an event | 6 | 1 format byte, the 4-byte key, and the 1-byte sequence number |
| Envelope of a relayed control transfer | 18 | The 2-byte length, the 6-byte header, the 7-byte unit address, the 1-byte channel, and the 2-byte payload length |

An OTA chunk carries at most 220 data bytes so that a worst-case control request
fits one relayed transfer. The dongle's largest transfer is one relayed control
transfer of 243 bytes in its 18-byte envelope.

## Code locations

| Subject | File |
|---|---|
| Message enums and commands | [`v1/tracker.rs`](../../crates/odyssey-protocol/src/v1/tracker.rs), [`v1/dongle.rs`](../../crates/odyssey-protocol/src/v1/dongle.rs) |
| Keys, control headers, and the endpoint and topic marker types | [`v1/rpc.rs`](../../crates/odyssey-protocol/src/v1/rpc.rs) |
| Lengths and frame I/O | [`v1/frame.rs`](../../crates/odyssey-protocol/src/v1/frame.rs) |
| `Hello` and protocol versions | [`v1/hello.rs`](../../crates/odyssey-protocol/src/v1/hello.rs), [`version.rs`](../../crates/odyssey-protocol/src/version.rs) |
| Capability bits | [`v1/capabilities.rs`](../../crates/odyssey-protocol/src/v1/capabilities.rs) |
| Report payloads | [`reports.rs`](../../crates/odyssey-protocol/src/reports.rs) |
| Size limits | [`v1/limits.rs`](../../crates/odyssey-protocol/src/v1/limits.rs) |
