# Dongle firmware

The dongle firmware runs on the nRF52840 USB dongle. The dongle connects one tracker and up to three supported accessories to a computer, relaying between BLE and USB. Accessories have their own slots and never take the tracker's.

## Features

| Feature | Details |
|---|---|
| USB | VID 0x1915, PID 0x5212 |
| Host protocol | Numeric wire protocol `0.10.0` over bulk endpoints and EP0, with postcard messages in `HostToDongle` and `DongleToHost` |
| Relay | Opaque per-unit transfers on the L2CAP control and data channels |
| BLE central | Four connections using trouble-host with nrf-sdc, one for the tracker and three for accessories |
| Device management | Pairing mode, bond storage, and device connection management |
| L2CAP CoC | Credit-based flow control for data transfer |
| Accessories | Marker Control Board, DryFireMag, and MantisX, with correlated USB completions, acknowledged marker writes, and raw shot notifications |

## Architecture

```
┌─────────┐         USB         ┌────────────┐     BLE     ┌───────────────┐
│   PC    │ ←─────────────────→ │  Dongle    │ ←─────────→ │ Tracker       │
│         │      (postcard)     │ (nRF52840) │             └───────────────┘
└─────────┘                     │            │             ┌───────────────┐
                                │  - USB mux │ ←─────────→ │ Up to three   │
                                │  - Storage │             │ accessories   │
                                └────────────┘             └───────────────┘
```

## Update the dongle in Odyssey Desktop

Before you update, [set up the dongle](#set-up-the-dongle). Then open **Devices** in Odyssey Desktop and select **Update dongle**. Desktop verifies `app.bin`, requests buttonless Odyssey DFU, and checks the installed application version after the dongle reconnects. Trackers and accessories disconnect during the update.

Do not unplug the dongle or move it to another USB port until Desktop confirms the update is complete.

If the dongle has no DFU runtime interface, as with firmware `0.1.14`, Desktop can't enter DFU from the application. Put the dongle in factory DFU with its physical controls, then run [dongle setup](#set-up-the-dongle).

The Odyssey update stage writes the application to a single flash slot. The application confirms its boot after its services start. If the transfer fails or the application does not confirm, the stage waits in Odyssey DFU. To retry over USB, select **Recover dongle**. The dongle does not return to the previous application version. Updates don't touch saved bonds, which are in a separate partition.

The dongle waits for the flash commit before it reports that pairing finished or that a bond-management request succeeded. You can start an update right after a successful pairing without losing the new bond or its saved name.

### Crash recovery and logging

Release builds keep the CDC ACM serial interface for defmt logs. Logging uses a separate interface from the postcard control and relay transport. Normal operation does not need the serial port open.

On panic, the application briefly polls USB to flush queued logs, then triggers a fault and resets. After three faults without a healthy minute between them, the dongle enters Odyssey DFU. To recover it over USB, select **Recover dongle**. This path needs no button.

The Odyssey stage starts a 60-second watchdog on every boot, including confirmed applications and DFU. On confirmed boots, the application feeds the watchdog without waiting for USB configuration. The watchdog runs during sleep and pauses while a debugger halts the CPU.

### Set up the dongle

**Set up dongle** installs the Odyssey update stage as a Nordic application and leaves the factory bootloader in place. The pinhole button always returns the dongle to factory DFU, even after setup. If the dongle enters factory DFU, run **Set up dongle** again.

Before you start, make sure the factory dongle you want to set up is the only one connected. Keep it plugged in until setup finishes. Neither setup nor recovery needs SWD.

1. Put the dongle in factory DFU with its physical button:
   - On the Laird/Ezurio BL654 USB (451-00004), press and release the pinhole reset button while USB stays connected.
   - On the Fanstel USB840F, hold down the Bootloader button while you plug the dongle into USB. Keep holding it for two seconds, then release it.
2. In Odyssey Desktop, open **Devices** and select **Set up dongle**. To set up from a terminal instead, run `odyssey-cli mux provision`. The CLI uses the dongle release in the firmware pack that `ODYSSEY_FIRMWARE_PACK_DIR` names, such as the output of `nix build .#dongle-local-pack`.
3. If the host prompts you, repeat the button action from step 1 to re-enter factory DFU. If the dongle does not appear, repeat the button action once more.

The prompt in step 3 appears after setup installs a bridge application. Setup installs the bridge when the factory bootloader needs staging space or an Odyssey stage is already installed. The bridge overwrites the application journal, so a confirmed application that crashes cannot block recovery. Saved bonds stay outside the bridge's flash range. The bridge can stay parked without USB. The host follows the selected physical USB port, even if the dongle reports a different USB serial.

If setup fails, put the dongle in factory DFU and run **Set up dongle** again.

### Board profiles and image checks

Fanstel and Laird/Ezurio dongles run the same Odyssey stage logic, but each needs packages signed for its own factory bootloader. On the tested Fanstel USB840F and Laird/Ezurio BL654 USB units, factory DFU reports a bootloader at `0xF4000`. Setup tries each matching vendor package and continues with the first signed init packet the bootloader accepts. Nordic validates that packet before it creates a data object, so a rejected vendor key does not erase or write application flash. A board profile does not mean every nRF52840 dongle is supported.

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

Run these commands from the repository root. `cargo xtask dongle --help` lists every command.

```bash
# app.bin and vendor bridge and update-stage ZIPs
cargo xtask dongle dist

# Build the application and program it over SWD. The dongle needs the Odyssey update stage.
cargo xtask dongle flash-swd

# Print the defmt log from the dongle's serial port
cargo xtask dongle attach --port COM79
```

### Development build

```bash
# Debug build with more logging
cargo build

# Check code size
cargo size --release
```

To build for the nRF52840 DK, which logs over RTT instead of USB serial, run:

```bash
cargo build --release --config .cargo/config-dk.toml --features rtt
```

The build reads the memory map that the `BOARD` environment variable selects: `firmware/memory/memory-dongle.kdl` for `dongle` or when it is unset, and `firmware/dongle-fw/memory-dk.kdl` for `dk`. The Cargo configurations set the variable.

## Memory layout

The layout is configured for nRF52840 with nrf-sdc (SoftDevice Controller).

### Flash

Flash is 1 MiB in total. The dongle [memory map](../memory/memory-dongle.kdl) defines these ranges. Each end address is exclusive.

| Region | Start | End | Size |
|---|---|---|---|
| Nordic MBR | `0x00000` | `0x01000` | 4 KiB |
| Odyssey update stage | `0x01000` | `0x0B000` | 40 KiB |
| Odyssey stage state | `0x0B000` | `0x0C000` | 4 KiB |
| Odyssey application | `0x0C000` | `0xCC000` | 768 KiB |
| Saved bonds/settings | `0xCC000` | `0xDE000` | 72 KiB |

The factory bootloader sits at a board-specific address outside these partitions.

### RAM

RAM is 256 KiB in total. The MBR/bootloader handoff reserves the first eight bytes.

The SDC reservation is 54,096 bytes, for four centrals with 18 TX and 18 RX buffers. That is exactly what the controller asks for with this configuration (`Builder::required_memory`), so it has to change along with it. A smaller allocation makes controller initialization fail before the USB command tasks start.

trouble-host has four connections and 24 L2CAP channels, on the existing 64-packet pool. The firmware runs one tracker task plus three accessory GATT session task instances.

A hardware stress run is required before release. Linker bounds enforce the flash limits of the application and the update stage.

## Host protocol

The dongle speaks numeric wire protocol `0.10.0`. Dongles have [their own version](../../docs/development/protocol.md#protocol-versions), so a change to the protocol of trackers alone leaves it as it is. The vendor interface has class 0xFF, subclass 0, and `bInterfaceProtocol` = `odyssey_protocol::USB_INTERFACE_PROTOCOL`, the postcard format-generation byte `1`. This byte is versioned separately from the wire protocol's semver. Each transfer carries one length-prefixed postcard message (`odyssey_protocol::v1::frame`). The `v1` module defines the postcard wire format.

Two links carry `HostToDongle`:

- Bulk OUT (up to 512 bytes per transfer). Responses, events, and relayed control transfers come back on bulk IN endpoint `0x81`, at most `odyssey_protocol::v1::DONGLE_TX` bytes per transfer. Relayed reports come back on bulk IN endpoint `0x82`.
- EP0 vendor requests on interface 0: SEND = bmRequestType Vendor|Interface|OUT, bRequest 0x30, wIndex 0, payload up to 256 bytes. RECV = Vendor|Interface|IN, bRequest 0x31, wIndex 0, one `Response` per read, zero length while the response is not ready. The dongle stalls a SEND while its request queue is full. The host then sends it again.

A `Response` goes back on the link its request arrived on. Everything the dongle sends unprompted (`DevicesChanged`, `PairingResult`, `AccessoryCompletion`, `AccessoryEvent`, and `Relay`) uses only the bulk IN endpoints. A host therefore reads both bulk IN endpoints before it starts pairing and never polls EP0 for events. To enter Odyssey DFU, a host sends a standard USB DFU `DETACH` on the DFU runtime interface.

### Requests (`HostToDongle::Request { id, body }`)

- `Hello` returns identity, firmware version, control protocol version, OTA relay revision, schema hash, and limits. It is the first request on each link.
- `SupportedEndpoints` lists the command keys the dongle implements. Link permissions still apply.
- `ListDevices`, `SubscribeDevices`, and `UnsubscribeDevices` cover the connected tracker. While the host is subscribed, a `DevicesChanged` follows every connect and disconnect. It has the list as it is when it is sent, so one can stand for several changes.
- `ListBonds`, `ClearBonds`, `AddBond`, and `UpdateBondName` manage the tracker's bond. `AddBond` replaces the one before it.
- `ListAccessoryBonds` and `RemoveAccessoryBond` manage the pairings with marker boards. The dongle keeps up to six, and pairing another board fails while all six places are taken. Before it pairs a board, the desktop app removes the oldest pairing it has no use for.
- `StartPairing` and `CancelPairing` control pairing mode. The dongle connects to the first tracker it finds in pairing mode and retries it until the requested time is up. Once found, that tracker replaces the paired one: the dongle disconnects the paired tracker, and forgets it when the new bond is saved. Each pairing sends one `PairingResult`: the new bond, `Timeout`, or `Cancelled`. `ClearBonds` cancels a pairing too. A pairing that another `StartPairing` replaces sends none, and once a bond is being saved, `CancelPairing` comes too late and the bond is the result. Only a saved bond stays: after any other result the dongle forgets the new tracker and connects to the paired one again.
- `Accessory(request)` is answered `Ok` once queued, or `Busy` when the queue is full. The result follows as an `AccessoryCompletion` that carries the request's own id.
- `MarkerOta(request)` sends a marker control frame and reads its status, or queues a data write without response, or, when the frame is empty, waits for the next data notification. The host can queue up to four data writes before it collects receipts. The reply includes the negotiated frame limit. A larger frame returns `InvalidArgument`.

The dongle answers a request it can't decode, such as one that a newer host defines, with `Error::Unsupported`.

### Relay

`HostToDongle::Relay { unit, channel, bytes }` writes `bytes` unchanged to the
tracker's L2CAP channel (Control = PSM 0x80, Data = PSM 0x81).
`DongleToHost::Relay` carries traffic in the opposite direction. A relayed
control transfer follows a postcard-rpc header on the control endpoint. A
relayed report has no header and uses the data endpoint. To gate a relayed
control message, the dongle reads its key. It decodes no payload.

When compatibility families differ, the dongle keeps device discovery and the
OTA relay available if it supports the baseline OTA revision. It accepts
tracker `Hello` and `Ota` on the control channel and permits `MarkerOta` on a
connected marker board. Normal tracker traffic and pairing stay gated.

Accessory addresses use canonical most-significant-byte-first order, matching native host Bluetooth addresses. Tracker UUID byte order is unchanged.

### Accessory lifecycle and security

The background scanner owns controller scanning for tracker pairing, accessories and name caching. It stops for each connect, because the controller does one at a time. Once connects have held the radio for more than 5 s, for example to a tracker that is off, the next one waits until the scan has run for 2 s. Accessories and the tracker being paired connect first and skip that wait, but only three times in a row. Accessory Scan only controls discovery reporting. The discovery cache holds 24 peers and records each one's BLE address kind. Name-only Mantis and DryFireMag advertisements are supported. GATT discovery verifies shared profile UUIDs before a connection counts as successful.

Firmware **0.1.12+** forwards versioned marker service-data countdowns as
`PairingWindow` events. Zero means closed, and an open window counts down
from 180 (`odyssey_protocol::marker_control::ENROLLMENT_SECONDS`).
Unknown versions and malformed payloads do not report a window. Discovery and
name reports are independent of pairing status. Older dongle firmware provides
no pairing status, so updated desktop enrollment stays disabled until both the
board and the selected dongle support it. Mux protocol was **0.3.0** at that
point, and existing accessory event indices are unchanged.

Each of the three accessory sessions has its own bounded command queue. Connect completes after service and characteristic discovery and notification subscription. For markers, it completes after security plus an acknowledged OFF write. Disconnect cancels pending connect, security, and GATT work, and acknowledges the observed link teardown. A teardown timeout is an error. USB reset, deconfiguration, and physical disable stop all accessory sessions and invalidate pending USB replies. Tracker reconnect policy is unchanged.

Markers use standard SMP and six separate persistent accessory bond slots, one per supported screen. The stored tracker record keeps the format of earlier firmware, with places for three trackers. Only the first is used. New ownership requires explicit host enrollment plus the board's physical enrollment window. The dongle accepts enrollment only after a successful flash write (including GC retry) and the board's acknowledged OFF write. A background storage owner finishes in-flight persistence even if the caller cancels. cfg-noodle sequential records keep the previous committed record across interrupted writes. Failed persistence reports BondStorage and never reports success.

Only host MarkerDemand commands renew the board lease. Queued demand older than two seconds is rejected. The dongle has no renewal timer. The board's six-second lease limits stale ON demand after a host failure. Just Works enrollment gives no MITM resistance inside the physical pairing window.

`MarkerMode { address, mode }` writes the board's Mode characteristic (`Auto = 0`, `Off = 1`, `On = 2`) on an existing marker session and completes only after the GATT write is acknowledged. The dongle discovers the characteristic when the command arrives, so connecting to boards without it still works. The host uses the command to set a board back to Auto after a short button press left it in On or Off, and then disconnects.


## BLE implementation

### trouble-host with nrf-sdc

The dongle runs Embassy's trouble-host BLE stack on Nordic's SoftDevice Controller (nrf-sdc). It uses the central role with one tracker and three accessory connections, and L2CAP connection-oriented channels (CoC) for data transfer. It pairs and bonds with persistent bond storage, and it reconnects automatically when a connection drops.

### Radio time

The tracker's link runs on the 2M PHY and carries packets of up to 251 bytes (data length extension), so most messages fit in one packet. Both sides have to support long packets, and each side asks for its own direction. Both sides transmit at +3 dBm, the most that the trackers' nRF5340 can do.

The dongle and its tracker talk every 2.5 ms, and the dongle and an accessory every 30 ms. A link starts with 7.5 ms, because Bluetooth allows no shorter one at first. The dongle then asks for 2.5 ms (Bluetooth's shorter connection intervals). A tracker with older firmware refuses, and its link stays at 7.5 ms.

Every connection has 2.5 ms for certain at its turn. A turn runs on while a side has more to send and no other connection is due. At 2.5 ms the tracker alone fills the radio's time, so each turn of an accessory takes the place of one of the tracker's. With three accessories, about 300 turns a second are left for the 180 camera frames of the fastest tracker. The constants and the checks of this sum are in [`dongle-link/src/airtime.rs`](../dongle-link/src/airtime.rs). Accessory intervals must stay a multiple of the tracker's, or the turns drift into each other and one of the two is dropped ([Nordic's scheduling rules](https://nrfconnectdocs.nordicsemi.com/ncs/latest/nrfxlib/softdevice_controller/doc/scheduling.html)).

The short interval has a price while a tracker is connected. An accessory's turn can no longer run on, so an update of a marker board through the dongle can take more than twice as long. The background scan gets what the turns leave, in shorter pieces, so it takes more advertisements to notice a device.

### Connection flow

1. The dongle enters pairing mode when the host requests it over the USB control endpoint.
2. It scans for a tracker in pairing mode and connects to the first one it finds.
3. It saves the bond to flash storage, in place of the one before it. That is the tracker it connects to.
4. On startup, it reconnects the paired tracker automatically. Accessories connect only when the host requests it.
5. It opens L2CAP CoC channels for bidirectional data transfer.
6. It routes packets between the USB bulk endpoints and the BLE L2CAP channels.

## Current status

### Implemented
- [x] USB device speaking wire protocol `0.10.0` (bulk and EP0)
- [x] BLE central role with trouble-host stack
- [x] Independent tracker/accessory connection budgets (one tracker, three accessories)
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

Defmt logging is enabled. To view the logs, use `probe-rs` with a debug probe, or an RTT viewer for real-time logging.

To change the log level, edit `.cargo/config.toml`:
```toml
[env]
DEFMT_LOG = "info"  # Options: trace, debug, info, warn, error
```

### Debugging

With the RTT feature enabled:
```bash
# Build, flash and run on a DK with RTT logging
cargo xtask dongle flash-dk

# Attach to a running DK with probe-rs
cargo xtask dongle attach-dk
```

Without RTT, logs go out over the USB serial interface. Use a serial monitor to view the defmt logs.

### Testing

1. Flash the application firmware over DFU.
2. Connect the dongle to the PC over USB.
3. Put the dongle in pairing mode through the USB control endpoint.
4. Put the tracker in pairing mode.
5. Wait for it to bond and connect. This happens automatically.
6. Check that `odyssey-cli mux list` shows the tracker.

The ignored host test `recovery_then_runtime_detach_reaches_hello` flashes one
assigned dongle twice and checks Hello after each trial deadline. To run it, set
`ODYSSEY_OFFLINE=1`, set `ODYSSEY_FIRMWARE_PACK_DIR` to a pack written by
`cargo xtask dongle local-pack` (see [the firmware guide](../README.md#test-an-update-through-odyssey-desktop)), and set
`ODYSSEY_DONGLE_HIL_SERIAL` to the dongle's 16-digit Odyssey USB serial.
Then run it from the repository root in the host development shell:

```bash
cargo test --offline -p odyssey-hub-server --lib \
  recovery_then_runtime_detach_reaches_hello -- --ignored --nocapture
```

The following checks use the same dongle and pack variables. Run them one at a
time so that only one test uses the hardware:

```bash
cargo test --offline -p odyssey-hub-server --lib \
  three_failed_app_trials_fall_back_then_recover -- --ignored --nocapture

ODYSSEY_HIL_UUID=<Lite1-UUID> cargo test --offline -p odyssey-hub-server --lib \
  lite1_pairing_relay_and_dongle_update_preserve_bond -- --ignored --nocapture
```

The fallback check deliberately replaces the application with an infinite loop,
waits for trial recovery, and tries to restore the pack's application before it
reports a failure. Keep the dongle connected for the whole check.
The pairing check adds a real Lite1 bond, verifies relayed Hello and firmware
status before and after an update, and checks that existing tracker and dongle
bonds remain. It does not clear bonds or replace tracker firmware.

## Troubleshooting

When you work with the dongle, you might encounter the following issues.

### Trackers don't connect

- Make sure the tracker is advertising and in pairing mode.
- Check that the tracker is bonded. To reset bonds, use `ClearBonds`.
- Make sure the pairing timeout hasn't expired.
- Check that no other tracker was paired with the dongle since. It holds one tracker, and a new one replaces it.

### The computer doesn't detect the dongle

- Check that the VID/PID is 0x1915:0x5212.
- Make sure the USB cable supports data and is not charge-only.
- Try a different USB port.
- On Windows, check that the WinUSB driver is installed.

### Pairing doesn't work

- Send the `StartPairing` control message with an appropriate timeout.
- The blue LED should flash during pairing mode.
- Bonded devices are stored in flash and persist across resets.
- To remove all bonds, use `ClearBonds`.

## See also

- `crates/odyssey-protocol`: postcard wire definitions (`v1::HostToDongle`, `v1::DongleToHost`). The protocol version of dongles is numeric `0.10.0`.
- [trouble-host](https://github.com/embassy-rs/trouble): Embassy BLE host stack
- [nrf-sdc](https://github.com/alexmoon/nrf-sdc): Nordic SoftDevice Controller bindings
