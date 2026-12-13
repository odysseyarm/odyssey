# Firmware development

Odyssey firmware supports ATS trackers, USB dongles, and marker control boards.
Use this guide for builds, hardware checks, flashing, and recovery. Release
preparation and compatibility metadata belong in the
[release guide](releases.md).

## Build and test

From the repository root, use `cargo xtask firmware <board> build` to build a
board. `lite1` and `marker-control-board` also support `check`. Common board
names are `lite1`, `legacy-atslite`, `legacy-vm`, and `marker-control-board`.
The dongle has its own `cargo xtask dongle` commands. Use `nix develop .#firmware`
for the pinned firmware toolchain and hardware tools.

Hardware tests are opt-in and may write device state. Check each test's listed
device, image, and probe requirements before running it; reserve the connected
hardware for one process.

### Test an update through Odyssey Desktop

A local pack is a firmware pack built from this checkout, so Desktop installs
the firmware through its normal update path before anything is published. Nix
builds the packs:

```sh
nix build .#firmware-local-pack
ODYSSEY_FIRMWARE_PACK_DIR=result cargo run --release -p odyssey-desktop
```

`firmware-local-pack` holds every updatable device. A single-device pack keeps
Desktop from offering the build to other connected units:

| Output | Device |
| --- | --- |
| `firmware-lite1-local-pack` | ATS Lite1 |
| `firmware-legacy-atslite-local-pack` | Legacy ATS Lite |
| `firmware-marker-control-board-local-pack` | Marker control board |
| `dongle-local-pack` | USB dongle |

The outputs run `cargo xtask firmware <board> local-pack <out>` and
`cargo xtask dongle local-pack <out>` over the Nix-built images. Run by hand,
the command adds its device to a pack already in `<out>`. Without `--images`
it builds the board with Cargo first; `dongle local-pack` then runs `dist`,
which needs a clean tree. A Cargo build is not byte-identical to the Nix one:
the legacy ATS Lite application measured 348,548 bytes from Cargo and 333,444
bytes from Nix. Test release behavior with the Nix outputs.

A pack lists one release per device. Its version is the build stamp the
firmware reports, such as `0.1.26-dev+g1210b30776cb.dirty`, so
Desktop's version check after the update matches. The command refuses an
application or stage2 image that does not carry the version it is listed
under, which happens when the checkout changed after the build. The net core
carries no stamp and is not checked. Dual-core packs require the stage2
bootloader they carry, so Desktop installs it first.

### Read USB startup diagnostics

Open **Devices → Show USB diagnostics** in Odyssey Desktop to read startup status
from a USB-connected ATS Lite1, Legacy ATS Lite, Odyssey Dongle, or Odyssey
Marker Control Board. Select **Copy report** to copy the report for troubleshooting.
Desktop reads a separate, read-only USB string descriptor. Older firmware
without that descriptor can still report its application version, but does not
report startup status. Seeing the application version does not mean startup
completed.

On Lite1 and marker boards, **Product serial** matches the label on the unit
and box. **USB serial number** identifies the hardware even if the manufacturing
record is missing, fails validation, or the firmware predates product labels.
Reading either number needs no network connection.
In recovery mode, use the DFU device's USB hardware ID to look up the label
in the production log. The bootloader does not read the manufacturing page.

The report includes the last startup phase reached on the current boot. It
also shows the phase of a previous crash if its record survived the reset in
RAM. Unplugging or losing power can clear that record.

The [USB diagnostics protocol](../crates/odyssey-protocol/src/usb_diagnostics.rs)
defines the descriptor format across products. Startup status works independently
of detailed `defmt` logging. Dongles stream `defmt` over USB serial. ATS Lite
applications use RTT.

USB diagnostics cannot report failures before USB bring-up or after the
application core stalls and stops answering USB requests. Those failures still
need SWD debugging where probe access is available.

The Lite1 and legacy ATS Lite network cores configure two peripheral links with
six 251-byte TX buffers and six RX buffers per link. The controller requires
11,864 bytes of static memory with this configuration, measured on Lite1.
A smaller allocation returns `EINVAL` before BLE starts; USB startup can still complete.

The shared ATS settings worker retries a failed write after garbage collection before
it reports a completed flush.

Dongles derive a static-random BLE address from their device identity by setting
the top two address bits. Their USB identity does not change. A dongle that used
an address without those bits needs re-pairing when it adopts this derivation.
Manual bonding with `odyssey-cli bond` uses the same derived address.
The desktop displays the installed firmware's full identity and suppresses an update
to that same identity unless the bundled network core requires an upgrade.

## Firmware library boundaries

Board applications wire peripherals and start tasks; drivers and protocol state belong in
libraries. Each board resolves its own Cargo graph, so nRF52840 and nRF5340 HAL features never
unify across applications.

- `atslite-common` is an nRF5340 application-core library: network core, power management,
  settings, and dual-core OTA flash backend. nRF52840 boards must not depend on it.
- `legacy-common` shares PAJ tracking, image mode, and USB handling between legacy ATS Lite
  and VM. Its `Platform` trait delegates board-specific behavior, including settings flush
  before reset.
- `ota-channel` owns the HAL-independent OTA request/reply service. Chip libraries supply
  `better_ota::Slots`; applications only start the task and wire its handle. VM's `Platform`
  declares no BLE OTA service.
- `legacy-vm` owns nRF52840 board wiring and BMI270 support; `legacy-atslite` owns its
  nRF5340 board wiring and ICM support. Neither application implements shared protocol logic.

Nix release builds of both ATS Lite trackers and the marker control board use
immediate-abort panics to fit their fixed flash regions. Marker builds also select
the compact SHA-256 software backend, which is about 6.7 KiB smaller per image
(measured) and slower per byte.

## Board flashing

For legacy boards and the marker control board, `cargo xtask firmware <board> flash`
runs `probe-rs download` with read-back verification and a reset. Probe-rs picks
the flash algorithm for each nRF5340 core from the addresses in the merged HEX.
A normal flash erases the sectors it touches, and on dual-core boards it also
clears the boot-state pages.

The other commands go further or do less. `flash-chiperase` erases the whole
chip. `flash-recover` explicitly permits erasing protected memory, which
includes settings and security keys. `flash-app` writes only the application,
and `reset` goes through probe-rs. Nordic `mergehex` is still used at build time
to package images. It flashes nothing.

For a full Lite1 flash, use `assemble-lite1` and
[`provision-lite1`](#lite1-provisioning-and-image-integrity).
`lite1 build` produces separate components, not the `merged.hex` that
`lite1 flash` expects. Omit the four label fields to leave a blank unit
unassigned or preserve its existing record. Provisioning erases both cores
after backup. Pass `--keep-settings` to restore calibration and bonds.

### Provision a production unit

Use the same `merged.hex` for every unit of the same product and firmware
release. Keep the serial number out of that file. Assign a unique serial in
the production log before connecting the unit to a single J-Link. Save the
hardware revision, batch, manufacture date, and image checksum with the serial.
The log is the recovery source after a chip erase. The programmer cannot
detect a serial already assigned to another unit.

Run only the command for the connected board. Replace the examples with the
values from the log. Use a new backup directory for each run.

```sh
cargo xtask firmware provision-lite1 --image lite1/merged.hex --backup-dir backups/L1-000001 \
  --serial L1-000001 --revision A.1 --batch B01 --date 2026-12-01
cargo xtask firmware provision-marker-control-board --image marker/merged.hex --backup-dir backups/M-000001 \
  --serial M-000001 --revision A.1 --batch B01 --date 2026-12-01
```

The [programmer](firmware-image/src/manufacturing.rs) accepts serials of
1–64 uppercase ASCII letters, digits, or hyphens. Hardware
revisions take 1–8 characters and batches take 1–16. Both also accept
lowercase ASCII letters, periods, and underscores. Dates use `YYYY-MM-DD`.
Firmware and Desktop accept printable ASCII within the serial length limit.
The programmer can change the label alphabet without a firmware release.

After verification, check **Product serial** in [USB diagnostics](#read-usb-startup-diagnostics)
against the log and use that number on both the unit and the box. Record the
USB hardware ID alongside it.

Omit all four fields when reprovisioning a unit to keep its existing record,
even without `--keep-settings` on Lite1. An unassigned development board stays
unassigned. To correct or restore a damaged record, check the hardware ID
against the log first, then pass all four fields and `--replace-manufacturing`.
Use `--keep-settings` on Lite1 to retain calibration and bonds. Firmware updates
and settings resets leave the record alone. A raw chip erase or recovery does not.

## USB DFU reset protocol

Lite1, legacy ATS Lite, and marker applications advertise `bitWillDetach`.
They schedule a reset into their bootloader when accepting runtime DETACH.
USB continues running during an assumed 100 ms reset grace period, twice the
50 ms that USB 2.0 section 9.2.6.4 gives a device to complete a request
without a data stage.
Nordic USBD exposes no status-stage completion event, so this delay does not
prove host acknowledgement. The hardware test checks the response seen by
the host. Device-driven reset avoids a host USB reset, which `nusb` cannot
issue on Windows. Every `better-dfu` bootloader rejects DETACH in `dfuIDLE`
with a STALL and `dfuERROR`; DETACH is not a command to return to the application.
After a download, the bootloader returns its final manifestation status
while scheduling the same deferred reset.

## Test rig power control

`wake-lite1` and `off-lite1` power a Lite1 on and off when it sits on a YKUSH3
port with an SWD probe attached:

```sh
cargo xtask firmware wake-lite1 --probe <VID:PID:SERIAL> --ykush <serial> --port <1-3>
cargo xtask firmware off-lite1 --probe <VID:PID:SERIAL> --ykush <serial> --port <1-3>
```

A Lite1 that powers up on USB can stay in a charging wait with its network core
held in reset. probe-rs treats that held core as locked and will only attach
after erasing the chip, so `wake-lite1` does not attach to wake the unit. It
switches the port on, waits for the probe to read the supply, and pulses
nRESET; the application boots straight through after a pin reset. It then
waits until probe-rs can attach, which needs the network core the application
releases, and repeats the pulse up to three times before failing. The probe
must have nRESET wired to the unit, which rules out probes without a reset
line, such as the Raspberry Pi Debug Probe.

`off-lite1` switches the port off. A unit still in the charging wait then
enters ship mode by itself. A booted unit keeps running on its battery, so the
command sets the application's pending ship-mode flag through probe-rs and
resets the unit, which then enters ship mode. The command reports which of the
two happened. It counts the unit as off once the probe reads its supply below
1.7 V. On probes that cannot measure the supply, three failed probe-rs reads in
a row count instead, which a wiring fault also produces.

Both commands need `odyssey-cli` on `PATH`, and `off-lite1` also needs
`probe-rs`.

### Hardware power-cycle test

The Linux hardware test checks USB enumeration and probe voltage across ship
mode, wake, and repeated power-off. Run it only when explicitly selected.
Assign the probe, YKUSH3 port, and USB sysfs path to the same unit:

```sh
export ODYSSEY_RIG_PROBE=<VID:PID:SERIAL>
export ODYSSEY_RIG_YKUSH=<serial>
export ODYSSEY_RIG_PORT=<1-3>
export ODYSSEY_RIG_USB_PATH=/sys/bus/usb/devices/<bus-port.path>
cargo test --manifest-path crates/xtask/Cargo.toml --release \
  firmware::rig::tests::power_cycle_preserves_usb_boot_and_ship_mode \
  -- --ignored --exact --nocapture --test-threads=1
```

The unit must start awake with USB identity `1915:5211`. The test does not flash
firmware or erase storage. It attempts to leave the unit awake even if a test
step fails. The rig commands need `odyssey-cli` and `probe-rs` on `PATH`.
Only one process may use the assigned rig while the test runs.

The test requires a voltage-sensing probe. Its assumed off threshold is
0.1 V, stricter than the command's 1.7 V threshold. A low VTref reading does
not measure leakage current or prove that the battery and PMIC are unpowered.

### USB DFU hardware test

The USB hardware test requires a successful runtime DETACH acknowledgement
and waits for device-driven bootloader entry without a host USB reset. In
the bootloader it checks that DETACH stalls with `errSTALLEDPKT` and
`dfuERROR`. It then updates the inactive
Lite1 application bank and checks that the bootloader exposes the other bank
after the application boots. It installs the original bank to leave the unit
in application mode. Both banks are written during this test.

The unit must run a stage2 of `0.0.6` or newer (integrity-header format). The image directory must
contain raw `app-a.bin` and `app-b.bin` files matching the firmware version
already running on the unit. The UUID is the device's USB serial as hex.
Close other software that opens the unit before running the test:

```sh
export ODYSSEY_HIL_UUID=<12-hex-digit-USB-serial>
export ODYSSEY_HIL_IMAGES=<firmware-image-directory>
cargo test --release -p odyssey-hub-server --lib \
  firmware::hardware_tests::usb_dfu_activates_the_inactive_bank \
  -- --ignored --exact --nocapture --test-threads=1
```

The fielded legacy test writes to an assigned legacy ATS Lite over USB. It
requires a device running firmware from before the integrity-header format.
The image directory must be a `legacy-atslite` build with `net-core.bin`,
`app-a.bin`, and `app-b.bin`; it may also need `stage2-bootloader.bin` if the
device has not reached stage2 `0.0.6`. The test checks the application USB product
string, preserves stage1, updates net core and application, then verifies the
device reports protocol generation 1. The unit cannot be recovered over SWD.
Use only the intended device and compatible images.

```sh
export ODYSSEY_LEGACY_HIL_UUID=<12-hex-digit-USB-serial>
export ODYSSEY_LEGACY_HIL_IMAGES=<legacy-atslite-image-directory>
cargo test --release -p odyssey-hub-server --lib \
  firmware::legacy_hardware_tests::fielded_legacy_usb_update_preserves_stage1_and_reaches_protocol_one \
  -- --ignored --exact --nocapture --test-threads=1
```

## Marker control board

`marker-control-board` targets **nRF52833_xxAA**. That means one Cortex-M4
application and one USB DFU bootloader, with no network core and no staged
bootloader. The source is ported from
[marker-control-board](https://github.com/odysseyarm/marker-control-board/tree/9c0779478329d84e9bfaafd6b11119c7a6ee3dea),
and the GPIO mapping and PCAL6408A current selection match that revision.

Cold start, reset, DFU entry, and the fault handlers all force the four IR
outputs low. Cold start selects **Auto** with outputs off. A complete debounced
click of the power button cycles **Auto → On → Off → Auto**, and a button that
is already held at boot is ignored until it is released. Manual On overrides
automatic demand. Going back to Auto discards old demand, so the outputs stay
off until a fresh lease arrives. The radio stays available in Auto and Off, even
without USB power, because these modes do not enter System OFF. USB DFU runtime
stays available whenever USB is attached.

The board advertises **Odyssey Markers** with a stable FICR-derived static-random
address and accepts one GATT central.
[`odyssey_protocol::marker_control`](../crates/odyssey-protocol/src/marker_control.rs)
defines service UUIDs, raw control values, and lease and enrollment timing. The
hub writes its Hello request to the Hello characteristic, then reads the
board's reply from that same characteristic to check firmware identity and
wire compatibility.

In Auto, active demand enables the outputs for **6 seconds**. The hub renews
every **2 seconds**, and a disconnect, an explicit clear, or lease expiry
switches the outputs off. The hub sends demand only for registered boards whose
assigned screen has an active event subscriber. Unassigned boards stay off.
Several boards may share one of the six screen IDs.

Control writes require an encrypted link from the single approved owner bond.
An unencrypted write gets `INSUFFICIENT_ENCRYPTION`, and an encrypted write from
anyone else gets `INSUFFICIENT_AUTHORISATION`. To enroll, hold the power button
for **3 seconds** (after boot, starting from a released button). That opens a
30-second enrollment window. The host pairs inside it through BlueZ, WinRT or
the Odyssey dongle, and enrollment succeeds only when the board acknowledges the
OFF write, which happens after the owner bond is committed to flash and read
back. A new owner replaces the old one only after that commit.

To check a bonded connection with the pairing window closed, start the hub
and run the following command with the board's Bluetooth address. The test
uses the radio saved in the hub, negotiates Hello, and resets the board to Auto.

```sh
ODYSSEY_HIL_MARKER=C0:48:4D:00:00:01 cargo test -p odyssey-cli bonded_marker_accepts_control_after_hello -- --ignored
```

Hold the button for **10 seconds** to clear the owner bond (flash and the BLE
host's table), then open a fresh enrollment window. The LED turns red from the
3 second mark until the clear, flashes white four times when it is done, then
shows blue. Releasing before 10 seconds keeps the bond; the enrollment window
from the 3 second mark stays open.

Locked boards remain discoverable. The advertisement carries 128-bit service
data (AD type `0x21`) for the marker service UUID: version `1`, followed by one
byte of remaining enrollment seconds (`0..=30`, where zero means closed). The
full **Odyssey Markers** name is in the scan response. While the board is
advertising, that service data is refreshed whenever the window physically
changes and at each countdown boundary. Desktop enrollment goes by the deadline
the selected radio reports. Discovering a board is not enough.

The RGB status LED (PCAL6408A P5 red, P6 green, P7 blue, per schematic 117-27606
rev B) shows **blue** while the enrollment window is open and **red** while the button
is held toward a bond clear. Otherwise it is
**green** while outputs are on from hub demand, **yellow** in manual On,
**magenta** in manual Off, and dark in idle Auto. The expander has no PWM, so
colours are on/off mixes. If markers stay lit or dark while the hub shows Idle,
look at the LED: a short button click that left it yellow or magenta is why.

Pairing is LE Secure Connections **Just Works**. The link is encrypted and
bonded, but an active attacker who races the 30-second window is not kept out.
The lease limits stale demand after a host failure. A host keeps its stale OS
bond when a board is enrolled elsewhere, so forget the board in the OS before
re-enrolling. Desktop connects to a board only while its screen has demand or
during enrollment, and it disconnects after acknowledging OFF.

Build without writing hardware:

```sh
cargo xtask firmware marker-control-board check
cargo xtask firmware marker-control-board build
cargo xtask firmware marker-control-board dist-bootloader
```

`firmware/marker-control-board/build/merged.hex` combines the factory bootloader
and the application. The first migration from upstream firmware requires SWD:
`cargo xtask firmware marker-control-board flash`. This writes the board and
clears its boot-state page, so confirm ownership before flashing. `flash-app`
preserves the bootloader but clears swap state. Use it only with the matching
memory map.

Application updates use `build/app.bin` through Desktop, which prefixes the
56-byte integrity header (role `MarkerApp`, size, SHA-256). Bootloader 1.0.0
rejects raw uploads such as `dfu-util -d 1915:5223 -a 0 -D app.bin`.
Desktop sends a runtime detach. For physical recovery, hold the power button
(P0_11 low) while powering or resetting with USB attached. Missing or invalid
application vectors also leave the board in DFU. The application USB PID is
`0x5213` and the DFU PID is `0x5223`, with the same FICR-derived serial in both
modes. Only `APP` alternate 0 is exposed, which means replacing the bootloader
requires SWD. DFU requests persist in flash, and an incomplete download leaves
the board in DFU across resets.

[`memory/memory-marker-control-board.kdl`](memory/memory-marker-control-board.kdl)
defines bootloader code `0x00000..0x0c000` (48 KiB), the manufacturing page
`0x0c000..0x0d000`, the bootloader version page `0x0d000..0x0e000`, owner-bond pages
`0x0e000..0x10000`, state `0x10000..0x11000`,
application `0x11000..0x48000` (220 KiB), and DFU `0x48000..0x80000`
(224 KiB, including scratch). SWD firmware writes must skip the manufacturing
and owner-bond pages. A full-chip erase loses both the label record and the
owner. Restore the record from the production log and re-enroll the board.
Interrupted swaps resume. A trial image is confirmed only after the outputs and
the current driver initialize successfully, and an unconfirmed image reverts on
reset. Vector checks validate address ranges and Thumb entry; they do not prove
authenticity. Bootloader 1.0.0 additionally requires a matching image header
(role, size, and SHA-256) before activating a USB DFU download. The hash detects
corruption only.

Release tags and immutable published hashes follow the
[release guide](releases.md#marker-control-board).

## Bluetooth OTA

Odyssey Desktop reads the app and, for ATS Lite, net-core images from the
firmware pack it was installed with, verifies their size and SHA-256, then stages them
over an encrypted, owner-authorized BLE link. Marker control boards accept a
system Bluetooth controller or an Odyssey dongle. ATS Lite boards use an
Odyssey dongle or, on Linux, the computer's own Bluetooth adapter once it is
paired from Desktop ("Pair this computer"); the dongle relays packets and is
not an OTA receiver. The transfer library is shared by the marker and ATS Lite
applications.

ATS Lite stores multiple owner bonds and refuses another host when its bond
table is full. [`slot-table`](slot-table/src/lib.rs) implements slot selection.
Its static-random address is derived from the device UUID through
`odyssey_protocol::control::ble_address`. Desktop pairing and the on-device bond
table must agree; update recovery must preserve settings and bond keys.

Modern ATS Lite, legacy ATS Lite, and marker applications receive OTA requests
through the shared protocol. Transfers include CRC-32 and SHA-256 readback checks.
The device builds its image integrity header from the
image role, the size in `Begin`, and the SHA-256 of the staged readback, and writes it
before activation. These checks detect corruption, not publisher identity; see
[image integrity](releases.md#image-integrity-and-ota-compatibility).

Incomplete transfers are not activated. A complete image is read back and
checked before the application or boot state changes. ATS Lite's stage2
bootloader still performs the net-core install at reset; stage2 bootloader
updates themselves remain USB-only. Newly generated ATS Lite releases (both
boards) require stage2 bootloader `0.0.6`.
The direct-XIP journal cutover below still requires a paired SWD installation;
do not offer it as a standalone bootloader update to released units.
If a BLE update reports failure or the device enters
recovery, connect that same unit over USB and use Desktop's firmware update
flow; it verifies bootloader, application, and net-core versions after updates.

After a net-core copy, the network bootloader finishes its state-page write
before reporting success, then waits for stage2 to stop it. The application
alone starts the radio and IPC; starting them before that handoff leaves stale
state on the first boot after an update.

An interrupted radio transfer is cleared before the next transfer starts.
Marker staging erases flash one page at a time so the first data write does
not wait for the whole slot to erase. Network-core copies include flash-word
padding; image lengths and hashes exclude that padding.

ATS Lite stage2 bootloaders retry failed network-core copies within their
existing attempt limit, then enter USB DFU. A fallback application bank becomes
the recorded active bank so the next application update retains trial-boot rollback.

## Image capture and calibration

Modern Lite1 captures native 320×240 grayscale images over USB without rebooting.
Tracking pauses during capture and resumes when capture stops, its lease expires,
or USB disconnects. Images are USB-only. Legacy PAJ7025 captures native 98×98
NF/WF images, but stopping capture does not restore tracking.

**Legacy image capture requires reboot or power-cycle before tracking or settings
operations resume.** In Desktop use **Stop images & reboot legacy device**;
in vision-tool use **Stop preview & reboot legacy device**. Wait for a fresh USB
connection; a reboot acknowledgement alone does not prove tracking recovered.
USB disconnect alone does not exit image mode. Battery-powered units may stay on
after unplugging USB. Saved settings return at boot; reapply unsaved sensor edits.

Calibration runs in `odyssey-vision-tool` through **Image / camera calibration**.
It accepts paired NF/WF observations for stereo calibration. Keep captures and
fits associated with the same device UUID.

## Lite1 provisioning and image integrity

Modern Lite1 stage1 is immutable during updates. Stage2 `0.0.6` is the first
stage2 of the integrity-header image format and the first with the current Lite1
flash layout (stage1 32 KiB, stage2 64 KiB at `0x8000`, banks moved), and it does
not authenticate publishers. A unit running stage2 `0.0.5` or older cannot cross
that boundary over USB or OTA: migrate it only by physical SWD provisioning of
matching stage1, stage2, and application. The firmware pack records the boundary as
`factory_update_at: ["0.0.6"]` on `atslite1`
([rule](releases.md#pack-manifest-schema)). Legacy ATS Lite's layout did not
change, so it has no boundary and its units update over USB.
An OTA update cannot add a trusted verifier to unsigned units. See
[`firmware-image`](firmware-image/README.md) for image integrity limits and
future authentication design.

The Lite1 memory map is [`memory/memory-lite1.kdl`](memory/memory-lite1.kdl).
Stage1 occupies `0x00000..0x08000`, stage2 `0x08000..0x18000`, and each app bank
352 KiB. The shared stage2/network-core update staging area is 176 KiB.
The manufacturing page occupies `0xFB000..0xFC000`. The next 8 KiB remain
reserved for future storage. Settings occupy `0xFE000..0x100000`.
Role-specific 56-byte headers precede payloads; hashes and bounds checks
detect corruption, not publisher identity.
Fatal stage1 errors retry three times using uninitialized RAM, then halt; power
loss resets the count.

Provision only an assembled `merged.hex`. `provision-lite1` backs up both cores,
recovers network core before application core, programs and verifies each, and
leaves debug access open. Settings contain bond keys; protect the backup as
owner-only data. `--keep-settings` restores settings from that backup. The
command erases the device; use only for an authorized physical migration:

```sh
cargo xtask firmware provision-lite1 --image merged.hex --backup-dir <new-dir> [--keep-settings]
```

Boot and verify update recovery before locking debug. `cargo xtask firmware
lock-debug-lite1 --yes` locks both access ports; SWD cannot then read or write
either core. `nrfjprog --recover` unlocks by erasing the device, including
the manufacturing record, settings, bonds, and stage1.
Do not lock development units. Debug locking does not authenticate unsigned
updates. Keep ERASEPROTECT disabled so destructive CTRL-AP recovery remains
available.

Modern application trials use two-page journals at `0xF7000..0xF9000` on Lite1
and `0xF6000..0xF8000` on legacy ATS Lite. Stage2 state occupies `0xF6000` on
Lite1 and `0xFA000` on legacy ATS Lite.
This direct-XIP format requires paired bootloader/application installation
through SWD; erase the journal when switching formats. Do not offer it as a
standalone update to released units. Stage2 retries failed net-core copies and
enters USB DFU if retries fail. Recovery needs USB and a compatible host.

Both ATS Lite apps and stage2 bootloaders rebuild the standard library with size
optimization. Measure linked image size and stack use before adding code or log
statements. Lite1's LSM6DSV320X axis mapping `[y, x, -z]` remains unverified on
hardware; verify it before production.

## Nix firmware builds

`nix/firmware.nix` builds firmware ELFs and packages the same `cargo xtask`
image conversions used for releases. `nix develop .#firmware` provides flashing
and signing tools. Nix release builds use `DEFMT_LOG=info`; local Lite1 Cargo
builds default to debug. Use `DEFMT_LOG=info cargo build --release` for a
production-like local build.

The [release guide](releases.md) describes release artifacts.
Component references cover [dongles](dongle-fw/README.md),
[modern Lite1 stage1](lite1-stage1-bootloader/README.md),
[legacy ATS Lite stage1](legacy-atslite-stage1-bootloader/README.md),
and [USB DFU](better-dfu/README.md).
