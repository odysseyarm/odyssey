# Firmware development

The `firmware/` directory contains the firmware for the hardware that Odyssey
supports: ATS trackers, USB dongles, and marker control boards. This guide
covers builds, hardware tests, flashing, and recovery. For release preparation
and compatibility metadata, see the [release guide](releases.md).

## Build and test

To build a board, run `cargo xtask firmware <board> build` from the repository
root. Replace `<board>` with the board name, for example `lite1`,
`legacy-atslite`, `legacy-vm`, or `marker-control-board`. `lite1` and
`marker-control-board` also support `check`. The dongle has its own `cargo xtask dongle` commands. For the pinned
firmware toolchain and hardware tools, use `nix develop .#firmware`.

Hardware tests are opt-in and may write device state. Before you run a test,
check the device, image, and probe it requires, and make sure no other process
is using the connected hardware.

### Test an update through Odyssey Desktop

A local pack is a firmware pack built from this checkout. Desktop installs it
through its normal update path, so you can test an update before anything is
published. To build the pack with Nix and start Desktop with it, run:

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
`cargo xtask dongle local-pack <out>` over the Nix-built images. When you run
the command yourself, it adds its device to a pack already in `<out>`. Without
`--images`, it builds the board with Cargo first, and `dongle local-pack` then
runs `dist`, which needs a clean tree. A Cargo build is not byte-identical to
the Nix one: the legacy ATS Lite application measured 348,548 bytes from Cargo
and 333,444 bytes from Nix. Use the Nix outputs to test release behavior.

A pack lists one release per device. The release version is the build stamp
the firmware reports, such as `0.1.26-dev+g1210b30776cb.dirty`, so Desktop's
version check after the update matches. The command refuses an application or
stage2 image that does not carry the version it is listed under. That happens
when the checkout changed after the build. The net core carries no stamp and
is not checked. Dual-core packs require the stage2
bootloader they carry, so Desktop installs it first.

### Read USB startup diagnostics

To read startup status from a USB-connected ATS Lite1, Legacy ATS Lite,
Odyssey Dongle, or Odyssey Marker Control Board, select **Settings** >
**Show USB diagnostics** in Odyssey Desktop. To copy the report for
troubleshooting, select **Copy report**.

Desktop reads a separate, read-only USB string descriptor. Older firmware
without that descriptor can still report its application version, but not its
startup status. A reported application version does not mean startup
completed.

On Lite1 and marker boards, **Product serial** matches the label on the unit
and box. **USB serial number** identifies the hardware even if the manufacturing
record is missing, fails validation, or the firmware predates product labels.
Reading either number needs no network connection.
In recovery mode, look up the label in the production log by the DFU device's
USB hardware ID. The bootloader does not read the manufacturing page.

The report includes the last startup phase reached on the current boot. It
also shows the phase of a previous crash if its record survived the reset in
RAM. Unplugging or losing power can clear that record. For a crash of an ATS Lite,
**Crash details** gives the addresses `pc` and `lr` and the fault register `cfsr`.
[Releases](releases.md) explains how to turn an address into a line of code.
Firmware before this feature leaves that line out, as do dongles and marker boards.

Trackers and marker boards add `[ready]` to that phase once they have started
everything they need. A tracker whose motion sensor fails never shows it. The
manufacturing page on the website uses `[ready]` to check new units.

The [USB diagnostics protocol](../crates/odyssey-protocol/src/usb_diagnostics.rs)
defines the descriptor format across products. Startup status works independently
of detailed `defmt` logging. Dongles stream `defmt` over USB serial. ATS Lite
applications use RTT.

USB diagnostics cannot report failures before USB bring-up or after the
application core stalls and stops answering USB requests. Those failures still
need SWD debugging where probe access is available.

The Lite1 and legacy ATS Lite network cores configure two peripheral links with
six 251-byte TX buffers and six RX buffers per link, long packets (data length
extension) and shorter connection intervals. The allocation is 13,008 bytes,
exactly what the controller requires for this configuration. A smaller one
returns `EINVAL` before BLE starts. USB startup can still complete.

The shared ATS settings worker retries a failed write after garbage collection before
it reports a completed flush.

Dongles derive a static-random BLE address from their device identity by setting
the top two address bits. Their USB identity does not change. A dongle that used
an address without those bits needs re-pairing when it adopts this derivation.
Manual bonding with `odyssey-cli bond` uses the same derived address.
Desktop shows the full identity of the installed firmware and does not offer an
update to that same identity unless the bundled network core requires an
upgrade. USB string descriptor 4 carries the firmware stamp as text. Protocol
`Hello` and `Prop` carry it as `FirmwareVersion`, with an unknown or invalid
stamp represented as `Unknown`.

## Firmware library boundaries

Board applications wire peripherals and start tasks. Drivers and protocol state belong in
libraries. Each board resolves its own Cargo graph, so nRF52840 and nRF5340 HAL features never
unify across applications.

- `donger-common` holds what every tracker does the same way: the USB connection state, the host's
  `Hello`, and how settings are stored. Its `atslite` feature is for nRF5340 boards only. Which
  host gets the reports is decided in `odyssey-protocol`, so that the simulator runs it too.
- `atslite-common` is an nRF5340 application-core library: network core, power management,
  settings, and dual-core OTA flash backend. nRF52840 boards must not depend on it.
- `tracker-link` is the Bluetooth side of both ATS Lite trackers: advertising, pairing and the
  message channels. It also decides when a tracker that nobody uses turns off. `atslite-common`
  gives it the stored bonds, so it also runs in the pairing simulation.
- `atslite-net-core` is the network-core firmware of both ATS Lite trackers. `lite1-net-core` and
  `legacy-atslite-net-core` only add their memory map and version.
- `hci-commands` runs the Bluetooth commands of the application core on Nordic's controller and
  answers each one, with host tests.
- `legacy-common` shares PAJ tracking, image mode, and USB handling between legacy ATS Lite
  and VM. Its `Platform` trait delegates board-specific behavior, including which store the
  settings are in.
- `ota-channel` owns the HAL-independent OTA request/reply service. Chip libraries supply
  `better_ota::Slots`. Applications only start the task and wire its handle. VM's `Platform`
  declares no BLE OTA service.
- `dongle-link` holds the dongle's rules for its Bluetooth links as plain state, with host tests,
  and how the links share the radio's time.
  `dongle-fw` owns the tasks, the radio, and the flash.
- `report-queue` holds the reports that a tracker has yet to send, with host tests. When it is
  full, it drops the oldest camera frame or motion, and never a shot.
- `legacy-vm` owns nRF52840 board wiring and BMI270 support, and `legacy-atslite` owns its
  nRF5340 board wiring and ICM support. Neither application implements shared protocol logic.

Nix release builds of both ATS Lite trackers and the marker control board use
immediate-abort panics to fit their fixed flash regions. Marker builds also select
the compact SHA-256 software backend, which is about 6.7 KiB smaller per image
(measured) and slower per byte.

## Board flashing

`cargo xtask firmware <board> flash` programs the merged HEX and verifies it
before resetting the board. On ATS Lite1 and legacy ATS Lite, `nrfjprog` checks
network-core access before clearing boot-state pages, then programs both cores
and pulses nRESET. It can access a network core held in reset without a recovery
erase. If the access check fails, normal flashing stops before erasing anything.
Single-core boards use `probe-rs` for programming.

The other flash commands do more or less than `flash`:

| Command | What it does |
|---|---|
| `flash-chiperase` | Erases the whole chip. |
| `flash-recover` | Erases the whole chip, even when read-back protection is active, then flashes it. This erases settings, bonds, and the manufacturing record. |
| `flash-app` | Writes only the application, to both banks on ATS Lite1 and legacy ATS Lite. |
| `reset` | Resets the board through probe-rs. |

The build still uses Nordic `mergehex` to package images, but not to flash.

To flash a Lite1 during development, run `cargo xtask firmware lite1 flash`.
`lite1 build` wraps stage2, both app banks, and the net core in unsigned
integrity-header containers and writes `build/merged.hex` with the same
assembler as `assemble-lite1`. For production units, use
[`provision-lite1`](#lite1-provisioning-and-image-integrity). Omit the four
label fields to leave a blank unit unassigned or to keep its existing record.
Provisioning erases both cores after the backup. To restore calibration and
bonds, pass `--keep-settings`.

### Provision a production unit

Use the same `merged.hex` for every unit of the same product and firmware
release, and keep the serial number out of that file. Before you connect the
unit to a single J-Link, assign it a unique serial in the production log. Save
the hardware revision, batch, manufacture date, and image checksum with the
serial. The log is the recovery source after a chip erase, and the programmer
cannot detect a serial that is already assigned to another unit.

Run only the command for the connected board, with the values from the log in
place of the examples. Use a new backup directory for each run:

```sh
cargo xtask firmware provision-lite1 --image lite1/merged.hex --backup-dir backups/L1-000001 \
  --serial L1-000001 --revision A.1 --batch B01 --date 2026-12-01
cargo xtask firmware provision-marker-control-board --image marker/merged.hex --backup-dir backups/M-000001 \
  --serial M-000001 --revision A.1 --batch B01 --date 2026-12-01
```

The [programmer](firmware-image/src/manufacturing.rs) accepts serials of
1 to 64 uppercase ASCII letters, digits, or hyphens. Hardware
revisions take 1 to 8 characters and batches take 1 to 16. Both also accept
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
When they accept a runtime DETACH, they schedule a reset into their bootloader.
USB keeps running for an assumed 100 ms grace period before the reset. That is
twice the 50 ms that USB 2.0 section 9.2.6.4 gives a device to complete a
request without a data stage.
Nordic USBD exposes no status-stage completion event, so this delay does not
prove that the host acknowledged the request. The hardware test checks the
response the host sees. A device-driven reset avoids a host USB reset, which
`nusb` cannot issue on Windows. Every `better-dfu` bootloader rejects DETACH in
`dfuIDLE` with a STALL and `dfuERROR`. DETACH is not a command to return to the
application. After a download, the bootloader returns its final manifestation
status and schedules the same deferred reset.

`dfu-util` 0.11 does not handle a device that is not manifestation tolerant. It
polls once more after `dfuMANIFEST`, finds the device already reset, and
exits with status 74 and `unable to read DFU status after completion`. The
image is installed; check that the device re-enumerates instead.

## Test rig power control

On both ATS Lites, a 304 ms press of the power button turns the unit on. To turn
it off, release the button, then press it for another 304 ms. The unit powers
off when you let go. The PMIC sets the hold time for waking from ship mode, and
the application uses the same value everywhere else.

A unit without USB power also turns itself off when nobody has used it for 15
minutes, or when its battery is empty. Its light blinks red quickly for a second
first. Requests over Bluetooth count as use, and so do reports while the unit
moves, and a pairing that is under way. A connection alone does not, and neither
do reports from a unit that lies still, because Odyssey asks for them for as long
as it is open. `tracker-link` decides this in
[`unused.rs`](tracker-link/src/unused.rs), with host tests. The legacy VM can't
turn itself off.

A unit that is off starts its processor when the cable supplies it. It then
brings up USB and turns on once a computer has configured it. A charger never
does, so there the unit stays off until somebody presses the button. Its light
shows red while it charges and green when the battery is full. A unit that was
turned off with the cable in stays off at a computer too, and doesn't show up on
USB. The rule is in [`start.rs`](tracker-link/src/start.rs).

`wake-lite1` and `off-lite1` power a Lite1 on and off when it sits on a YKUSH3
port with an SWD probe attached:

```sh
cargo xtask firmware wake-lite1 --probe <VID:PID:SERIAL> --ykush <serial> --port <1-3>
cargo xtask firmware off-lite1 --probe <VID:PID:SERIAL> --ykush <serial> --port <1-3>
```

A Lite1 that is off on USB holds its network core in reset. probe-rs treats the
held core as locked and attaches only after erasing the chip, so `wake-lite1`
does not attach to wake the unit. Instead, it switches the port on, waits for the
probe to read the supply, and pulses nRESET. After a pin reset, the application
boots straight through, whatever is at the other end of the cable. The command
then waits until probe-rs can attach, which needs the application to release
the network core. It repeats the pulse up to three times before it fails. The
probe must have nRESET wired to the unit, so probes without a reset line, such
as the Raspberry Pi Debug Probe, can't be used.

`off-lite1` switches the port off. A unit that is off on USB then enters ship
mode by itself. A booted unit keeps running on its battery, so the
command sets the application's pending ship-mode flag through probe-rs and
resets the unit, which then enters ship mode. The command reports which of the
two happened. It counts the unit as off once the probe reads its supply below
1.7 V. On probes that can't measure the supply, three failed probe-rs reads in
a row count as off instead. A wiring fault produces the same result.

Both commands use `probe-rs` from `PATH`. They switch the YKUSH3 port through
the same `odyssey-usb-power` library as `odyssey-cli devices power`.

### Hardware power-cycle test

The Linux hardware test checks USB enumeration and probe voltage across ship
mode, wake, and repeated power-off. It runs only when you select it
explicitly. Set the probe, YKUSH3 port, and USB sysfs path for the same unit,
then run the test:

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
firmware or erase storage. It tries to leave the unit awake even if a test
step fails. The rig commands need `probe-rs` on `PATH`.
Only one process may use the assigned rig while the test runs.

The test requires a voltage-sensing probe. Its assumed off threshold is
0.1 V, stricter than the command's 1.7 V threshold. A low VTref reading does
not measure leakage current or prove that the battery and PMIC are unpowered.

### Tracker OTA hardware tests

Before you run these tests, close Desktop and the hub, and use a pack with one
release for the connected tracker. The tests write firmware, including stage2
and the net core when the release calls for them. The Bluetooth test needs a
paired dongle, and it uses the radio even if the tracker is plugged in.

```sh
export ODYSSEY_HIL_UUID=<12-hex-digit-USB-serial>
export ODYSSEY_FIRMWARE_PACK_DIR=<firmware-pack-directory>
cargo test -p odyssey-hub-server --lib ota_confirms_release \
  -- --ignored --nocapture --test-threads=1
```

To test rollback, run `usb_ota_reverts_unconfirmed_application` with an
application-only upgrade. The test sends `Confirm` during `Starting` and
checks that the tracker ignores it. It then withholds approval after
`AwaitingConfirmation` and checks that the original version and bank return
after the 90-second timeout.

To check compatibility with the previous application, select its running
version and a newer net core. Run `bluetooth_ota_confirms_release` alone.
The test checks that the application bank stays put and that the tracker
reports the new net-core version over Bluetooth.

To check radio recovery, run `bluetooth_matches_usb_after_recovery` with
both USB and the paired dongle connected. It reads both versions without
writing firmware. On a bench net core that rejects advertising, check that
the dongle loses the tracker. Install a newer working net core with
`usb_ota_confirms_release`, then rerun the radio check.

For `usb_ota_failed_trial_keeps_new_net_core`, use a newer net core and
a different application that fails sensor initialization before confirming
its boot. The original application must work with that net core. The test
checks the original version and bank after rollback. The net core stays
installed.

To test power loss, use a batteryless tracker on the assigned YKUSH3 socket.
Choose a different application version that runs on the installed stage2
and net core. The test writes only the application and cuts power three times:

1. After the first packet, the original bank must boot with no staged image.
2. Immediately after the commit reply, the test requests a power cut before
   the tracker resets. The new bank must boot and report `AwaitingConfirmation`.
3. With the trial still unconfirmed, the test cuts power again. The original
   bank must boot with no staged image.

The test then retries the update without interruption and confirms the new bank.

```sh
export ODYSSEY_RIG_YKUSH=<serial>
export ODYSSEY_RIG_PORT=<1-3>
cargo test -p odyssey-hub-server --lib usb_ota_survives_power_loss \
  -- --ignored --nocapture
```

For `usb_ota_retries_net_core_after_power_loss`, use the same rig with
the running application version and a newer net core. Power drops 1.5 s
after commit. The test checks the net-core version and application bank
after restart. Timing alone cannot prove that the copy was in progress.

After each cut the test restores power and waits up to two minutes for the
same tracker. If the board stays in the charging state, press its power
button or use `wake-lite1` with the attached probe.

### USB DFU hardware test

The USB hardware test requires a successful runtime DETACH acknowledgement
and waits for the device to enter its bootloader without a host USB reset. In
the bootloader, it checks that DETACH stalls with `errSTALLEDPKT` and
`dfuERROR`. It interrupts a download after the image header, restarts the
transfer without a USB reset, and checks that the bootloader exposes the other
bank after the application confirms its boot. It then installs the original
bank to leave the unit in application mode. The test writes both banks. Both
trackers must support OTA status queries so the test can wait for boot
confirmation.

The unit must run stage2 `0.0.6` or newer (the integrity-header format). The
image directory must contain raw `app-a.bin` and `app-b.bin` files that match
the firmware version already running on the unit. The UUID is the device's USB
serial as hex. Before you run the test, close other software that opens the
unit:

```sh
export ODYSSEY_HIL_UUID=<12-hex-digit-USB-serial>
export ODYSSEY_HIL_IMAGES=<firmware-image-directory>
cargo test --release -p odyssey-hub-server --lib \
  firmware::hardware_tests::usb_dfu_activates_the_inactive_bank \
  -- --ignored --exact --nocapture --test-threads=1
```

For a legacy ATS Lite with the same integrity-header support, set
`ODYSSEY_LEGACY_HIL_UUID` and `ODYSSEY_LEGACY_HIL_IMAGES` instead and run
`legacy_usb_dfu_resumes_interrupted_download`. Use matching legacy images.

The fielded legacy test writes to an assigned legacy ATS Lite over USB. It
requires a device that runs firmware from before the integrity-header format.
The image directory must be a `legacy-atslite` build with `net-core.bin`,
`app-a.bin`, and `app-b.bin`. It may also need `stage2-bootloader.bin` if the
device has not reached stage2 `0.0.6`. The test checks the application USB
product string, preserves stage1, updates the net core and application, then
verifies that the device reports protocol generation 1. The unit cannot be
recovered over SWD, so use only the intended device and compatible images.

```sh
export ODYSSEY_LEGACY_HIL_UUID=<12-hex-digit-USB-serial>
export ODYSSEY_LEGACY_HIL_IMAGES=<legacy-atslite-image-directory>
cargo test --release -p odyssey-hub-server --lib \
  firmware::legacy_hardware_tests::fielded_legacy_usb_update_preserves_stage1_and_reaches_protocol_one \
  -- --ignored --exact --nocapture --test-threads=1
```

## Marker control board

`marker-control-board` targets `nRF52833_xxAA`: one Cortex-M4 application and
one USB DFU bootloader, with no network core and no staged bootloader. The source is ported from
[marker-control-board](https://github.com/odysseyarm/marker-control-board/tree/9c0779478329d84e9bfaafd6b11119c7a6ee3dea),
and the GPIO mapping and PCAL6408A current selection match that revision.

Cold start, reset, DFU entry, and the fault handlers all force the four IR
outputs low. The standard firmware starts with the markers **Off** and the
status LED **yellow**. Press and release the button to turn the markers **On**
and the LED **green**. Press it again to turn them off. The application ignores
a button held through startup until you release it.

The standard build leaves out Bluetooth. No button sequence enables it. Desktop
shows the board on Devices for firmware updates and reads it in USB diagnostics
under Settings. During
calibration, turn the markers on by hand. The USB DFU bootloader blinks white.

### Bluetooth development boards

For authorized radio testing, build the application separately from the
standard release images:

```sh
cd firmware/marker-control-board
cargo build --release -Zbuild-std -Zbuild-std-features=optimize_for_size \
  --no-default-features --features dev-ble --target-dir target/dev-ble
```

The development image is `target/dev-ble/thumbv7em-none-eabihf/release/app`.
Keep it out of release packs. Installing the standard application over USB
restores manual operation. USB DFU checks the image hash but does not
authenticate the publisher.

The development build starts in **Auto**. Each short click advances through
**Auto → On → Off → Auto**. Returning to Auto discards the previous demand.
Bluetooth stays available in all three modes, even without USB power. Desktop
shows wireless controls when it sees the board advertising or connected.

The board advertises **Odyssey Markers** with a stable FICR-derived static-random
address and accepts one GATT central.
[`odyssey_protocol::marker_control`](../crates/odyssey-protocol/src/marker_control.rs)
defines service UUIDs, raw control values, and lease and enrollment timing. The
hub writes its Hello request to the Hello characteristic, then reads the
board's reply from that same characteristic to check firmware identity and
wire compatibility.

In Auto, active demand turns the outputs on for 6 seconds. The hub renews
every 2 seconds, and a disconnect, an explicit clear, or lease expiry
switches the outputs off. The hub sends demand only for registered boards whose
assigned screen has an active event subscriber. Unassigned boards stay off.
Several boards may share one of the six screen IDs.

Control writes require an encrypted link from the single approved owner bond.
An unencrypted write gets `INSUFFICIENT_ENCRYPTION`, and an encrypted write from
anyone else gets `INSUFFICIENT_AUTHORISATION`.

To enroll a host, press and hold the power button for 3 seconds, starting from
a released button after boot. This opens a three-minute enrollment window,
which closes as soon as the board saves the new bond. If the board is
connected, it waits for the link to close before it advertises again. The host
pairs inside the window through BlueZ, WinRT, or the Odyssey dongle.
Enrollment succeeds only when the board acknowledges the OFF write, which
happens after the owner bond is committed to flash and read back. A new owner
replaces the old one only after that commit.

To check a bonded connection with the pairing window closed, start the hub
and run the following command with the board's Bluetooth address. The test
uses the radio saved in the hub, negotiates Hello, and resets the board to Auto.

```sh
ODYSSEY_HIL_MARKER=C0:48:4D:00:00:01 cargo test -p odyssey-cli bonded_marker_accepts_control_after_hello -- --ignored
```

To clear the owner bond (in flash and in the BLE host's table) and open a
fresh enrollment window, press and hold the power button for 10 seconds, until
the LED flashes white four times. The LED is red from the 3-second mark until
the clear, and blinks blue after the white flashes. If you release the button
between 3 and 10 seconds, the bond is kept, and the enrollment window stays
open.

Locked boards remain discoverable. The advertisement carries 128-bit service
data (AD type `0x21`) for the marker service UUID: version `1`, followed by one
byte of remaining enrollment seconds (`0..=180`, where zero means closed). The
full **Odyssey Markers** name is in the scan response. The board updates the
service data in place when enrollment opens or closes and on each countdown
tick, without stopping advertising. Desktop enrollment goes by the deadline
the selected radio reports. Discovering a board is not enough.

In Auto, the green LED flashes for 50 ms every 3 seconds while idle. When the
hub turns the markers on, the LED stays green except for a 50 ms gap every
3 seconds. A steady green or yellow light means the button has taken control.
The LED blinks white during a wireless update. The PCAL6408A drives red on
P5, green on P6, and blue on P7 without PWM (schematic 117-27606 rev B).

Pairing is LE Secure Connections Just Works. The link is encrypted and bonded,
but it does not keep out an active attacker who races the three-minute window.
The lease limits stale demand after a host failure. A host keeps its stale OS
bond when a board is enrolled elsewhere, and replaces it when you enroll the
board there again. Desktop connects to a board only while its screen has demand
or during enrollment, and it disconnects after acknowledging OFF.

### Pairing simulation

`ble-sim` runs the board's Bluetooth code (`marker-control-board`, feature
`link`) and the dongle's handshake (`marker-link`) as two Linux processes on a
simulated radio. The test enrolls the board and then checks that it refuses a
stranger, survives a power cut, follows mode and demand writes, installs an
update, and forgets a cleared bond. It runs once with a fixed dongle address and
once with private addresses. A run covers about 200 simulated seconds and takes
a few seconds. A second test connects one dongle to two boards at the same time,
and a third finds a board by scanning while two trackers are off.

`test_tracker_pairing.py` does the same for an ATS Lite tracker (`tracker-link`) and
a dongle. It pairs them for the first time, again while they are connected, after
one of them forgot the other, and with a key that the computer gave them both, as
Desktop does. A stand-in for the network core answers the tracker's Bluetooth
commands with `hci-commands`, as the real one does.

Two more tests there cover the short interval between the two: the link gets 2.5 ms
when both support it, and stays at 7.5 ms with an older tracker. BSWorld's controller
does not have shorter connection intervals, so `short_intervals.py` adds them. The
tests show that our firmware asks for the interval and that the link holds with it.
They cannot show how Nordic's controllers agree on it, or how they divide the
radio's time between the tracker, accessories and the scan.

The radio comes from [BSWorld](https://github.com/XiaoMi/bsworld) and BabbleSim.
Follow the BSWorld README to set up a checkout and build BabbleSim, then run:

```sh
(cd firmware/ble-sim && cargo build)
sim="$PWD/firmware/ble-sim"
cd <bsworld-checkout>
source .venv/bin/activate
export BSWORLD_ROOT="$PWD" PYTHONPATH="$PWD"
export BSIM_OUT_PATH="$PWD/.cache/babblesim/build"
export BSIM_COMPONENTS_PATH="$PWD/.cache/babblesim/components"
python -m pytest -p bsworld.plugin -c pyproject.toml --rootdir "$sim" \
  "$sim"
```

CI builds the simulator but does not run it, because BSWorld is not packaged
there. The unit tests of `tracker-link` and `hci-commands` run in CI. The
simulation leaves out the SoftDevice Controller, the USB link, and the rest of the
dongle and tracker firmware.

### Standard builds and USB updates

To build without writing to hardware, run this from the repository root:

```sh
cargo xtask firmware marker-control-board check
cargo xtask firmware marker-control-board build
```

`firmware/marker-control-board/build/merged.hex` combines the factory bootloader
and the application. The first migration from upstream firmware requires SWD:
`cargo xtask firmware marker-control-board flash`. This command writes the
board and clears its boot-state page, so confirm ownership before you flash.
`flash-app` keeps the bootloader but clears swap state. Use it only with the
matching memory map.

Application updates use `build/app.bin` through Desktop, which prefixes the
56-byte integrity header (role `MarkerApp`, size, SHA-256). Bootloader 1.0.0
rejects raw uploads such as `dfu-util -d 1915:5223 -a 0 -D app.bin`.
Desktop sends a runtime detach.

To put the board into USB DFU mode by hand, hold down the power button while
you plug the board into USB or reset it with USB attached. The button pulls
P0_11 low. Missing or invalid application
vectors also leave the board in DFU. A runtime detach counts for one start.
After an incomplete download, the next reset starts the old application.

The application USB PID is `0x5213` and the DFU PID is `0x5223`, with the same
FICR-derived serial in both modes. Only `APP` alternate 0 is exposed, so
replacing the bootloader requires SWD.

[`memory/memory-marker-control-board.kdl`](memory/memory-marker-control-board.kdl)
defines the flash layout:

| Region | Range |
|---|---|
| Bootloader code | `0x00000..0x0c000` (48 KiB) |
| Manufacturing page | `0x0c000..0x0d000` |
| Bootloader version page | `0x0d000..0x0e000` |
| Owner-bond pages | `0x0e000..0x10000` |
| State | `0x10000..0x11000` |
| Application | `0x11000..0x48000` (220 KiB) |
| DFU | `0x48000..0x80000` (224 KiB, including scratch) |

SWD firmware writes must skip the manufacturing and owner-bond pages. A
full-chip erase loses both the label record and the owner. After one, restore
the record from the production log and re-enroll the board.

Interrupted swaps resume. The board checks the outputs and current driver
before it confirms a trial. For a Bluetooth trial on a development board, the bonded owner must also
reconnect and approve the new application within 90 seconds. Until then, the
outputs stay off and the board refuses further staging. A timeout resets the
board and reverts the swap. USB DFU recovery needs no Bluetooth connection.

Vector checks validate address ranges and Thumb entry. They do not prove
authenticity. Bootloader 1.0.0 also requires a matching image header (role,
size, and SHA-256) before it activates a USB DFU download. The hash detects
corruption only.

For release tags and immutable published hashes, see the
[release guide](releases.md#marker-control-board).

## Update paths

An ATS Lite that runs its application updates through one path. Desktop stages
the images over the OTA protocol, on USB for a plugged-in unit and on Bluetooth
otherwise, and the unit installs them when it resets. Both links reach the same
receiver.

A release that requires a newer stage2 bootloader than the unit runs takes two
rounds:

1. The first round stages only the stage2 bootloader and commits.
2. After the unit reconnects, Desktop reads its `Hello` and checks that it
   reports the new bootloader and still the old application.
3. The second round stages the net core, when the release carries a newer one,
   and the application.

The unit rejects a session that stages the net core and the bootloader
together, because they share the DFU staging area. That is why the bootloader
never travels in the second round.

Stage1 swaps a staged stage2 in on trial through embassy-boot. It records the
copy progress, so a power cut resumes the swap, and it reverts to the previous
stage2 if the new one never confirms.

Each image is confirmed by the next one up. Stage1 is immutable and confirms
nothing. Stage2 does not confirm itself. Once the application has booted, it
writes the stage1 confirmation (`better_boot::confirm_stage1`) in the same call
that confirms the application trial, and then refreshes the stage2 state page.
A stage2 that cannot get an application running therefore reverts at the next
reset. A stage2 sitting in DFU reverts only on reset, never mid-session. Stage2
still boots applications and enters DFU while stage1 is unconfirmed.

Until that confirmation lands, the net-core and bootloader staging area also
holds stage1's revert copy of the old stage2. While stage1 is unconfirmed,
these refuse to use the staging area:

- the application (`Begin` answers `Starting`)
- stage2 USB DFU (the net-core and bootloader alt settings fail)
- the stage2 net-core install

Application banks stay writable.

Both ATS Lite applications wait for tracking and the BLE host to start.
If the application or stage2 is on trial, the tracker then waits 10 seconds.
A reset before confirmation lets the bootloaders revert the trial. A normal
boot skips the delay. A stage2-only update and a USB DFU recovery confirm
locally, so they can finish even if the host has disconnected.

For an application staged over USB control or Bluetooth, the tracker also
needs approval from the updater. Desktop reconnects to the same unit, checks
the application, stage2, and net-core versions, and polls OTA status. During
`Starting`, the tracker ignores `Confirm`. Once it reports
`AwaitingConfirmation` with the expected bank, Desktop sends `Confirm`.
The application records the decision in flash. Desktop waits for `Ok` before
reporting success, including after USB DFU. If approval never arrives, the
tracker resets 90 seconds after startup and rolls back the application.
This does not undo a net-core installation.

Stage2 USB DFU is the recovery path. Desktop uses it only for a unit that already
sits in stage2 and for a wired unit whose stage2 is older than `0.0.3`, because those
releases do not bound their net-core install retries
(`RADIO_OTA_MIN_BOOTLOADER` in
[`update_manager.rs`](../crates/odyssey-desktop/src/components/firmware_update/update_manager.rs)).

### Recover a unit in update mode

For a unit in stage2 DFU mode, Desktop shows why the unit is in update mode,
in plain words, next to **Recover tracker**. Stage2 serves that reason
and the net-core version it last installed or saw running as USB string
descriptors 8 and 9
([`bootloader_diagnostics`](../crates/odyssey-protocol/src/bootloader_diagnostics.rs)).
An older stage2 serves neither, and Desktop treats both as unknown.

Recovery decides what to write from the versions the unit reports:

- It writes the stage2 bootloader only when the unit reports an older one than
  the release carries.
- It writes the net core unless the unit reports the version the release
  carries, so an unknown version is written.
- It always writes the application, then waits for the application's `Hello`
  to report the expected versions and for OTA status to confirm the boot.

A unit whose stage2 is older than the device's `oldest_updatable_bootloader`
shows the factory-update message instead.

Stage2 refuses writes to the net-core and bootloader staging area while stage1 has
not confirmed the running stage2, and only the booted application confirms it.
Recovery treats the refusal as a normal step. It writes the application, waits for
the application's `Hello`, and shows that it is finishing the update. It then stages
the net core over OTA, and the unit restarts once more. The application answers
`Begin` for those images with `Starting` until stage1 has confirmed, so Desktop asks
again every 2 seconds for up to 60 seconds. A refused bootloader write is left for
a later update when the running stage2 already meets the release's
`requires_bootloader`, and is an error otherwise.

### Resume an interrupted update

When an update starts, Desktop records the unit's UUID, the application version
the update installs, and the images it has written so far. The record lives in
the UI state file (`ui_state.json` in Odyssey's config directory) and is
removed after boot confirmation. A unit that appears in stage2 DFU
mode with a record for the release Desktop carries resumes without a click, and
skips the images the record lists. Desktop tries the resume once each time the
unit enters DFU mode. A unit without a record, or with a record for a different
release, waits for **Recover tracker**.

### A new application that cannot start a sensor

When the camera of a Lite1 or the motion sensor of any tracker does not start,
the application still starts USB, and on an ATS Lite Bluetooth and the OTA
receiver, without that sensor's reports, so the host can read why. An ATS Lite
confirms nothing then, and answers every OTA frame with `Code::SensorFailed`
instead of `Starting`.

Something is on trial when stage1 has not confirmed stage2
(`better_boot::stage1_state_confirmed`) or when the running application bank is
the pending one in the stage2 boot state (`active_slot` differs from
`pending_slot`). In that case the unit resets after 2 seconds, so the reply goes
out first and the bootloaders roll back. A confirmed bank keeps running without
the sensor and does not reset.

After an update, Desktop sees the code when it asks the reconnected unit for its
status. It records that version as failed for that unit, with the reason, and
does not offer it again by itself. Retrying takes a manual click, and a newer
release is offered as usual. Legacy ATS Lite signals the same failure if its
tracking loop returns a sensor error before confirmation.

## OTA over Bluetooth and USB

On Linux, Desktop looks for bonded trackers advertising service data with UUID
`9b7a1001-4f4e-4f44-5953-53455941524d`. The one-byte payload is `1` during
pairing and `0` otherwise. The tracker name is in the scan response. Desktop
uses `Hello` over L2CAP to identify the tracker after connecting. GAP appearance
is for display only: Motion Sensor for trackers and Generic Control Device for
marker boards. Update older trackers over USB or through a dongle before using
the computer's Bluetooth adapter.

Odyssey Desktop reads the app images, and for ATS Lite also the net-core and
stage2 bootloader images, from the firmware pack it was installed with. It
verifies their size and SHA-256, then stages them over an encrypted,
owner-authorized BLE link. For an ATS Lite plugged in over USB, it stages them
over the USB control link instead. Marker boards running `dev-ble` accept a
system Bluetooth controller or an Odyssey dongle. ATS Lite boards use an Odyssey
dongle or, on Linux, the computer's own Bluetooth adapter once it is paired
from Desktop ("Pair with this computer"). The dongle relays packets and is not an
OTA receiver. The marker and ATS Lite applications share the transfer library.

OTA revision 1 includes host approval and windowed marker transfers on both
Bluetooth routes. Tracker L2CAP and USB framing carry the same frames. Use a
dongle that reports the same OTA revision for Bluetooth relay. A unit that
reports a different revision, or none, is updated once through USB DFU.

If BlueZ lists only `read` and `write` on a bench marker's OTA
characteristic, BlueZ has cached an old layout that lacks the notification
descriptor and points at the wrong Hello handle. To resolve this issue, remove
the marker from Bluetooth settings and enroll it again.

An OTA-capable application binary ends with `OTA5` followed in flash by a
reserved word on the same erase page. USB DFU leaves that word erased. OTA
writes `HOST` there before activation. The application checks it only during a
trial. The standard marker application has no OTA footer, so Desktop offers
it only over USB.

ATS Lite stores multiple owner bonds and refuses another host when its bond
table is full. [`slot-table`](slot-table/src/lib.rs) implements slot selection.
Its static-random address is derived from the device UUID through
`odyssey_protocol::control::ble_address`. Desktop pairing and the on-device bond
table must agree. Update recovery must preserve settings and bond keys.

Modern ATS Lite, legacy ATS Lite, and marker applications receive OTA requests
through the shared protocol. Transfers include CRC-32 and SHA-256 readback checks.
The device builds its image integrity header from the
image role, the size in `Begin`, and the SHA-256 of the staged readback, and writes it
before activation. These checks detect corruption, not publisher identity. See
[image integrity](releases.md#image-integrity-and-ota-compatibility).

Incomplete transfers are not activated. A complete image is read back and
checked before the application or boot state changes. ATS Lite's stage2
bootloader still performs the net-core install at reset, and stage1 swaps in a
staged stage2 (see [Update paths](#update-paths)). Newly generated ATS Lite
releases (both boards) require stage2 bootloader `0.0.6`.
The direct-XIP journal cutover below still requires a paired SWD installation.
Do not offer it as a standalone bootloader update to released units.
If an update reports failure or the device enters recovery, connect that same
unit over USB. Desktop shows **Recover tracker** for a unit in update mode (see
[Recover a unit in update mode](#recover-a-unit-in-update-mode)) and verifies
bootloader, application, and net-core versions after updates.

After a net-core copy, the network bootloader finishes its state-page write
before reporting success, then waits for stage2 to stop it. The application
alone starts the radio and IPC. Starting them before that handoff leaves stale
state on the first boot after an update.

An interrupted radio transfer is cleared before the next transfer starts.
Marker staging erases flash one page at a time so the first data write does
not wait for the whole slot to erase. Network-core copies include flash-word
padding. Image lengths and hashes exclude that padding.

ATS Lite stage2 bootloaders retry failed network-core copies within their
existing attempt limit, then enter USB DFU. A fallback application bank becomes
the recorded active bank so the next application update retains trial-boot rollback.

## Image capture and calibration

Modern Lite1 captures native 320×240 grayscale images over USB without rebooting.
Tracking pauses during capture and resumes when capture stops, its lease expires,
or USB disconnects. Images are USB-only. Legacy PAJ7025 captures native 98×98
NF/WF images, but stopping capture does not restore tracking.

> [!IMPORTANT]
> After legacy image capture, tracking and settings operations resume only after
> a reboot or power cycle.

To stop capture and reboot, select **Stop preview & reboot legacy device** in
vision-tool. Desktop does not reboot the device itself. It asks you to restart
the tracker. Wait for a
fresh USB connection, because a reboot acknowledgement alone does not prove
that tracking recovered. Disconnecting USB alone does not exit image mode, and
battery-powered units may stay on after you unplug USB. Saved settings return
at boot. Reapply any unsaved sensor edits.

Calibration runs in `odyssey-vision-tool` through **Image / camera calibration**.
Print a chessboard or a grid of circles for it. Trackers with two PAJ7025 also
need paired NF/WF captures for stereo calibration. Keep captures and fits
associated with the same device UUID.

`cargo run -p odyssey-lens-calibration -- solve --help` calibrates from saved
pictures. With `--straighten` it also saves them without the lens distortion, so
you can check that straight edges come out straight.

## Lite1 provisioning and image integrity

Modern Lite1 stage1 is immutable during updates. Stage2 `0.0.6` is the first
stage2 with the integrity-header image format and the first with the current
Lite1 flash layout (stage1 32 KiB, stage2 64 KiB at `0x8000`, banks moved). It
does not authenticate publishers. A unit running stage2 `0.0.5` or older cannot
cross that boundary over USB or OTA. Migrate it only by physical SWD
provisioning of matching stage1, stage2, and application. The firmware pack records this as
`oldest_updatable_bootloader: "0.0.6"` on `atslite1`
([rule](releases.md#pack-manifest-schema)). Legacy ATS Lite's layout did not
change, so it has no boundary and its units update over USB.
An OTA update cannot add a trusted verifier to unsigned units. See
[`firmware-image`](firmware-image/README.md) for image integrity limits and
future authentication design.

The Lite1 memory map is [`memory/memory-lite1.kdl`](memory/memory-lite1.kdl):

| Region | Range or size |
|---|---|
| Stage1 | `0x00000..0x08000` |
| Stage2 | `0x08000..0x18000` |
| Each app bank | 352 KiB |
| Shared stage2/network-core update staging area | 176 KiB |
| Manufacturing page | `0xFB000..0xFC000` |
| Reserved for future storage | The next 8 KiB |
| Settings | `0xFE000..0x100000` |

Role-specific 56-byte headers precede payloads. Hashes and bounds checks
detect corruption, not publisher identity.
After a fatal error, stage1 retries three times, counting in uninitialized RAM,
then halts. Power loss resets the count.

Provision only an assembled `merged.hex`. `provision-lite1` backs up both cores,
recovers the network core before the application core, programs and verifies
each, and leaves debug access open. Settings contain bond keys, so protect the
backup as owner-only data. `--keep-settings` restores settings from that
backup. The command erases the device, so use it only for an authorized
physical migration:

```sh
cargo xtask firmware provision-lite1 --image merged.hex --backup-dir <new-dir> [--keep-settings]
```

Boot the unit and verify update recovery before you lock debug access. `cargo xtask firmware
lock-debug-lite1 --yes` locks both access ports, after which SWD cannot read or
write either core. `nrfjprog --recover` removes the lock by erasing the device,
including the manufacturing record, settings, bonds, and stage1.
Do not lock development units. Debug locking does not authenticate unsigned
updates. Keep ERASEPROTECT disabled so that destructive CTRL-AP recovery stays
available.

Modern application trials use two-page journals at `0xF7000..0xF9000` on Lite1
and `0xF6000..0xF8000` on legacy ATS Lite. Stage2 state occupies `0xF6000` on
Lite1 and `0xFA000` on legacy ATS Lite.
This direct-XIP format requires paired bootloader/application installation
through SWD. Erase the journal when you switch formats. Do not offer it as a
standalone update to released units. Stage2 retries failed net-core copies and
enters USB DFU if retries fail. Recovery needs USB and a compatible host.

Both ATS Lite apps and stage2 bootloaders rebuild the standard library with size
optimization. Measure linked image size and stack use before adding code or log
statements. Lite1's LSM6DSV320X axis mapping `[y, x, -z]` is not yet verified on
hardware. Verify it before production.

## Nix firmware builds

`nix/firmware.nix` builds firmware ELFs and packages the same `cargo xtask`
image conversions used for releases. `nix develop .#firmware` provides flashing
and signing tools. Nix release builds use `DEFMT_LOG=info`, and local Lite1 Cargo
builds default to debug. For a production-like local build, run
`DEFMT_LOG=info cargo build --release`.

The [release guide](releases.md) describes release artifacts.
Component references cover [dongles](dongle-fw/README.md),
[modern Lite1 stage1](lite1-stage1-bootloader/README.md),
[legacy ATS Lite stage1](legacy-atslite-stage1-bootloader/README.md),
and [USB DFU](better-dfu/README.md).
