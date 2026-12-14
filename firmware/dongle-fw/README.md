# Dongle Firmware

Firmware for the nRF52840 USB dongle. It is a BLE-to-USB mux for three trackers plus three supported accessories, and accessory slots never replace tracker slots.

## Features

- **USB Communication**: VID 0x1915, PID 0x5212
- **Host protocol (bulk + EP0)**: Numeric wire protocol `0.7.0`, postcard messages in `HostToDongle` / `DongleToHost`
- **Relay**: Opaque per-unit transfers on the L2CAP control and data channels
- **BLE Central**: Six connections using trouble-host with nrf-sdc, split into three tracker slots and three accessory slots
- **Device Management**: Pairing mode, bond storage, and device connection management
- **L2CAP CoC**: Credit-based flow control for data transfer
- **Accessories**: Marker Control Board, DryFireMag, and MantisX, with correlated USB completions, acknowledged marker writes, and raw shot notifications

## Architecture

```
┌─────────┐   USB (postcard generation 2) ┌────────────┐    BLE      ┌──────────┐
│   PC    │ ←─────────────────→ │  Dongle    │ ←─────────→ │  vm-fw   │
│         │                     │  (nRF52840)│             │ device 1 │
└─────────┘                     │            │ ←─────────→ │  vm-fw   │
                                │  - USB     │             │ device 2 │
                                │  - USB Mux │             │  vm-fw   │
                                │  - Storage │ ←─────────→ │ device 3 │
                                └────────────┘             └──────────┘
```

## Update the dongle in Odyssey Desktop

After [setting up the dongle](#set-up-the-dongle), open **Devices** and select
**Update dongle**. Desktop verifies `app.bin`, requests buttonless Odyssey
DFU, and checks the installed application version after reconnect. Keep the
dongle in the same USB port until Desktop confirms completion. Trackers and
accessories disconnect during the update.

If the dongle has no DFU runtime interface, as with firmware `0.1.14`, Desktop
cannot enter DFU from the application. Enter factory DFU with the dongle's
physical controls and run [dongle setup](#set-up-the-dongle).

The Odyssey update stage writes the application to a single flash slot. The
application confirms its boot after its services initialize. If the transfer
fails or the application does not confirm, the stage waits in Odyssey DFU.
Select **Recover dongle** to retry over USB. The dongle does not return to the
previous application version. Updates leave saved bonds in a separate partition.

Pairing completion and bond-management success replies wait for the flash
commit. An update can start immediately after a successful pairing without
discarding the new bond or its saved name.

### Crash recovery and logging

Release builds retain the CDC ACM serial interface for defmt logs. Logging
uses a separate interface from the postcard control and relay transport.
Opening the serial port is not required for normal operation.

On panic, the application briefly polls USB to flush queued logs, then
triggers a fault and resets. Three faults without a healthy minute between
them send the dongle to Odyssey DFU. Recover it over USB with **Recover dongle**;
no button is needed for this path.

The Odyssey stage starts a 60-second watchdog on every boot, including
confirmed applications and DFU. The application feeds it without waiting for
USB configuration on confirmed boots. The watchdog runs during sleep and
pauses while a debugger halts the CPU.

### Set up the dongle

**Set up dongle** installs the Odyssey update stage as a Nordic application.
The factory bootloader stays in place. The pinhole always returns to factory
DFU, even after setup. If you enter factory DFU, run **Set up dongle** again.

Connect only the factory dongle you want to provision. Enter factory DFU with
its physical button:

- On the Laird/Ezurio BL654 USB (451-00004), press and release the pinhole reset
  button while USB remains connected.
- On the Fanstel USB840F, hold Bootloader while connecting USB, keep holding
  for two seconds, then release.

In Odyssey Desktop, open **Devices** and select **Set up dongle**. From a
terminal, run `odyssey-cli mux provision` instead. The CLI uses the dongle
release in the firmware pack that `ODYSSEY_FIRMWARE_PACK_DIR` names, such as
the output of `nix build .#dongle-local-pack`.

Setup installs a bridge application when the factory bootloader needs staging
space or an Odyssey stage is already installed. The bridge overwrites the
application journal, so a confirmed application that crashes cannot block
recovery. Saved bonds stay outside the bridge's flash range.

After installing the bridge, the host prompts you to use the same button action
again to re-enter factory DFU. If the dongle does not appear, repeat the button
action once. The bridge can remain parked without USB. The host follows the
selected physical USB port, even if the dongle reports a different USB serial.

Keep the dongle plugged in throughout setup. If setup fails, enter factory
DFU and run **Set up dongle** again. Neither setup nor recovery needs SWD.

### Board profiles and image checks

Fanstel and Laird/Ezurio use the same Odyssey stage logic but need packages
signed for their respective factory bootloaders. On the tested Fanstel USB840F
and Laird/Ezurio BL654 USB units, factory DFU reports a bootloader at
`0xF4000`. Setup tries each matching vendor package and continues with the
first signed init packet the bootloader accepts. Nordic validates that packet
before it creates a data object, so a rejected vendor key does not erase or
write application flash. A board profile does not imply support for every
nRF52840 dongle.

The tested Fanstel USB840F returns to its application after DFU inactivity.

The [BL654 USB factory bootloader](https://www.ezurio.com/documentation/quick-start-guide-bl654-usb-for-nordic-sdk-zephyr)
is Nordic's open bootloader. It accepts unsigned application updates.
Odyssey DFU checks the application image's component, length, and SHA-256.
These checks detect corruption but do not authenticate a publisher.

## Building

### Prerequisites

- Rust nightly toolchain
- `nrfutil` with the `nrf5sdk-tools` extension (`nrfutil install nrf5sdk-tools`) to build Nordic DFU packages
- A supported nRF52840 Fanstel or Laird/Ezurio BL654 USB (451-00004) dongle. Use factory DFU for setup and Odyssey DFU for routine application updates.

### Build release artifacts

Run from the repository root (`cargo xtask dongle --help` lists every command):

```bash
# app.bin and vendor bridge and update-stage ZIPs
cargo xtask dongle dist

# Print the defmt log from the dongle's serial port
cargo xtask dongle attach --port COM79
```

### Development Build

```bash
# Debug build with more logging
cargo build

# Check code size
cargo size --release
```

## Memory Layout

Configured for nRF52840 with nrf-sdc (SoftDevice Controller):

- **Flash**: 1 MiB total. The dongle [memory map](../memory/memory-dongle.kdl)
  defines these ranges with exclusive ends:
  - Nordic MBR: `0x00000`–`0x01000` (4 KiB)
  - Odyssey update stage: `0x01000`–`0x0B000` (40 KiB)
  - Odyssey stage state: `0x0B000`–`0x0C000` (4 KiB)
  - Odyssey application: `0x0C000`–`0xCC000` (768 KiB)
  - Saved bonds/settings: `0xCC000`–`0xDE000` (72 KiB)
  - Factory bootloader: board-specific address outside these partitions

- **RAM**: 256 KiB total, with the first eight bytes reserved by the MBR/bootloader handoff
  - SDC reservation: 76,800 bytes, six centrals, 18 TX and 18 RX buffers. Smaller allocations fail controller initialization before USB command tasks start. nrf-sdc 0.4 needs about 61.9 KB by an off-target measurement that has not been confirmed on hardware, so the reservation keeps headroom.
  - trouble-host: six connections and 24 L2CAP channels, on the existing 64-packet pool
  - Three tracker task instances plus three accessory GATT session task instances
  - A hardware stress run is required before release. Linker bounds enforce the application and update stage flash limits.

## Host protocol

The dongle speaks numeric wire protocol `0.7.0`. The vendor interface has class 0xFF, subclass 0, and `bInterfaceProtocol` = `odyssey_protocol::USB_INTERFACE_PROTOCOL`, the postcard format-generation byte `3`. This byte remains independent of wire semver. Each transfer carries one length-prefixed postcard message (`odyssey_protocol::v1::frame`). The `v1` module defines the postcard wire format.

Two links carry `HostToDongle`:

- Bulk OUT (up to 512 bytes per transfer). Responses, events, and relayed control transfers come back on bulk IN endpoint `0x81`, at most 265 bytes per transfer. Relayed reports come back on bulk IN endpoint `0x82`.
- EP0 vendor requests on interface 0: SEND = bmRequestType Vendor|Interface|OUT, bRequest 0x30, wIndex 0, payload up to 256 bytes. RECV = Vendor|Interface|IN, bRequest 0x31, wIndex 0, one `Response` per read, zero length while the response is not ready.

A `Response` goes back on the link its request arrived on. Everything the dongle sends unprompted (`DevicesChanged`, `PairingResult`, `AccessoryCompletion`, `AccessoryEvent`, and `Relay`) uses the bulk IN endpoints only, so a host reads both before it starts pairing and never polls EP0 for events. A host enters Odyssey DFU with a standard USB DFU `DETACH` on the DFU runtime interface.

### Requests (`HostToDongle::Request { id, body }`)
- `Hello`: identity, firmware version, control protocol version, OTA relay revision, schema hash, and limits. This is the first request on each link.
- `ListDevices`, `SubscribeDevices`, `UnsubscribeDevices`: connected trackers (up to three). While subscribed, `DevicesChanged` follows every connect and disconnect.
- `ListBonds`, `ClearBonds`, `AddBond`, `UpdateBondName`
- `StartPairing`, `CancelPairing`
- `Accessory(request)`: answered `Ok` once queued or `Busy` when the queue is full. The result follows as `AccessoryCompletion` carrying the request's own id.
- `MarkerOta(request)`: sends a marker control frame and reads its status, queues a data write without response, or waits for the next data notification when the frame is empty. The host can queue up to four data writes before collecting receipts. The reply includes the negotiated frame limit. Larger frames return `InvalidArgument`.

An undecodable request, such as one a newer host defines, is answered `Error::Unsupported`.

### Relay
`HostToDongle::Relay { unit, channel, bytes }` writes `bytes` unchanged to the
tracker's L2CAP channel (Control = PSM 0x80, Data = PSM 0x81).
`DongleToHost::Relay` carries traffic in the opposite direction. A relayed
control transfer follows a postcard-rpc header on the control endpoint. A
relayed report has no header and uses the data endpoint. The dongle reads the
key of a relayed control message to gate it and decodes no payload.

When compatibility families differ, the dongle keeps device discovery and the
OTA relay available if it supports the baseline OTA revision. It accepts
tracker `Hello` and `Ota` on the control channel and permits `MarkerOta` on a
connected marker board. Normal tracker traffic and pairing stay gated.

Accessory addresses use canonical most-significant-byte-first order, matching native host Bluetooth addresses. Tracker UUID byte order is unchanged.

### Accessory lifecycle and security

The existing background scanner owns controller scanning for tracker pairing and name caching. Accessory Scan only controls discovery reporting. The discovery cache holds 24 peers, including BLE address kind. Name-only Mantis/DryFireMag advertisements are supported, and GATT discovery verifies shared profile UUIDs before a connection counts as successful.

Firmware **0.1.12+** forwards versioned marker service-data countdowns as
`PairingWindow` events. Zero means closed, and valid open values are `1..=30`.
Unknown versions and malformed payloads do not report a window. Discovery and
name reports are independent of pairing status. Older dongle firmware provides
no pairing status, so updated desktop enrollment stays disabled until both the
board and the selected dongle support it. Mux protocol was **0.3.0** at that
point, and existing accessory event indices are unchanged.

The three accessory sessions have independent bounded command queues. Connect completes after service/characteristic discovery and notification subscription, or for markers after security plus an acknowledged OFF write. Disconnect cancels pending connect/security/GATT work and acknowledges observed link teardown. A teardown timeout is an error. USB reset, deconfiguration, and physical disable stop all accessory sessions and invalidate pending USB replies. Tracker reconnect policy stays unchanged.

Markers use standard SMP and six separate persistent accessory bond slots, one per supported screen, which leaves the tracker bond record format and the three tracker bond slots unchanged. New ownership requires explicit host enrollment plus the board's physical enrollment window. The dongle waits for a successful flash write (including GC retry) and the board's acknowledged OFF write before it accepts enrollment. A background storage owner finishes in-flight persistence even if the caller cancels. cfg-noodle sequential records preserve the previous committed record across interrupted writes, and failed persistence reports BondStorage. It never reports success.

Only host MarkerDemand commands renew the board lease. Queued demand older than two seconds is rejected. No dongle renewal timer exists. The board's six-second lease limits stale ON demand after a host failure. Just Works enrollment gives no MITM resistance inside the physical pairing window.

`MarkerMode { address, mode }` writes the board's Mode characteristic (`Auto = 0`, `Off = 1`, `On = 2`) on an existing marker session and completes only after the GATT write acknowledgement. The characteristic is discovered when the command arrives, which leaves connecting to boards without it unaffected. The host uses the command to reset a board that a short button press left in On/Off back to Auto. Then it disconnects.


## BLE Implementation

### trouble-host with nrf-sdc

The dongle runs Embassy's trouble-host BLE stack on Nordic's SoftDevice Controller (nrf-sdc):
- **Central role** with three tracker and three accessory connections
- **L2CAP CoC** (Connection-oriented Channels) for data transfer
- **Pairing and bonding** with persistent bond storage
- **Connection management** with automatic reconnection

### Connection Flow

1. Device enters pairing mode when requested via USB control endpoint
2. Scans for advertising peripherals and captures new devices
3. Bonds are persisted to flash storage
4. On startup, automatically reconnects bonded trackers. Accessories connect only on host request.
5. L2CAP CoC channels established for bidirectional data transfer
6. Routes packets between USB bulk endpoints and BLE L2CAP channels

## Current Status

### Implemented
- [x] USB device speaking wire protocol `0.7.0` (bulk and EP0)
- [x] BLE central role with trouble-host stack
- [x] Independent tracker/accessory connection budgets (three each, six total)
- [x] L2CAP credit-based flow control for data transfer
- [x] Persistent storage for device bonds (flash via cfg-noodle)
- [x] BLE bonding and pairing with security
- [x] Reconnection logic for dropped connections
- [x] Pairing mode with timeout and LED indicators
- [x] Bond clearing and device management
- [x] Bidirectional data routing framework

### TODO
- [ ] Add `AddDevice`/`RemoveDevice` to data/control protocols

## Development

### Logging

Defmt logging is enabled. View logs with:
- `probe-rs` if using a debug probe
- RTT viewer for real-time logging

Log level can be changed in `.cargo/config.toml`:
```toml
[env]
DEFMT_LOG = "info"  # Options: trace, debug, info, warn, error
```

### Debugging

With RTT feature enabled:
```bash
# Build, flash and run on a DK with RTT logging
cargo xtask dongle flash-dk

# Attach to a running DK with probe-rs
cargo xtask dongle attach-dk
```

Without RTT, logs go out over the USB serial interface. Use a serial monitor to view the defmt logs.

### Testing

1. Flash application firmware via DFU
2. Connect to PC via USB
3. Enter pairing mode via USB control endpoint
4. Start vm-fw devices in pairing mode
5. Devices will bond and connect automatically
6. Use protodonge-rs client to communicate

The ignored host test `recovery_then_runtime_detach_reaches_hello` flashes one
assigned dongle twice and checks Hello after each trial deadline. Set
`ODYSSEY_OFFLINE=1`, `ODYSSEY_FIRMWARE_PACK_DIR` to a pack written by
`cargo xtask dongle local-pack` (see [the firmware guide](../README.md#test-an-update-through-odyssey-desktop)), and
`ODYSSEY_DONGLE_HIL_SERIAL` to the dongle's 16-digit Odyssey USB serial.
Run it from the repository root in the host development shell:

```bash
cargo test --offline -p odyssey-hub-server --lib \
  recovery_then_runtime_detach_reaches_hello -- --ignored --nocapture
```

The following checks use the same dongle and pack variables. Run them
separately so that only one test owns the hardware:

```bash
cargo test --offline -p odyssey-hub-server --lib \
  three_failed_app_trials_fall_back_then_recover -- --ignored --nocapture

ODYSSEY_HIL_UUID=<Lite1-UUID> cargo test --offline -p odyssey-hub-server --lib \
  lite1_pairing_relay_and_dongle_update_preserve_bond -- --ignored --nocapture
```

The fallback check deliberately replaces the application with an infinite loop,
waits for trial recovery, and attempts to restore the pack's application before
reporting a failure. Keep the dongle connected throughout the check.
The pairing check adds a real Lite1 bond, verifies relayed Hello and firmware
status before and after an update, and checks that existing tracker and dongle
bonds remain. It does not clear bonds or replace tracker firmware.

## Troubleshooting

### Connection Issues

- Ensure vm-fw devices are advertising and in pairing mode
- Check that devices are bonded (use ClearBonds to reset)
- Verify pairing timeout hasn't expired
- Check BLE connection count hasn't exceeded 7 devices

### USB Not Detected

- Verify VID/PID (0x1915:0x5212)
- Check USB cable supports data (not charge-only)
- Try different USB port
- Check WinUSB driver installed (Windows)

### Pairing Issues

- Use StartPairing control message with appropriate timeout
- Blue LED should flash during pairing mode
- Bonded devices are stored in flash and persist across resets
- Use ClearBonds to remove all bonds if needed

## See Also

- `crates/odyssey-protocol` - postcard wire definitions (`v1::HostToDongle`, `v1::DongleToHost`); wire protocol version is numeric `0.7.0`
- [trouble-host](https://github.com/embassy-rs/trouble) - Embassy BLE host stack
- [nrf-sdc](https://github.com/alexmoon/nrf-sdc) - Nordic SoftDevice Controller bindings
