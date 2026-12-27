# ATS Lite1 stage2 bootloader (nRF5340)

The second-stage (stage 2) bootloader for the ATS Lite1 updates firmware over USB DFU (Device Firmware Update). It uses [`better-boot`](../better-boot/src/lib.rs) for the boot state and [`better-dfu`](../better-dfu/src/lib.rs) for the USB DFU protocol.

## Flash layout

This bootloader is stage 2 of a two-stage boot system. The [memory map](../memory/memory-lite1.kdl) divides flash as follows:

| Region | Size | Start | Contents |
|---|---|---|---|
| Stage 1 | 32K | `0x00000000` | Installs a staged stage 2 and starts stage 2. |
| Stage 2 | 64K | `0x00008000` | This bootloader. It picks the application bank and handles USB DFU updates. |
| Application bank A | 352K | `0x00018000` | One of the two application banks. |
| Application bank B | 352K | `0x00070000` | The other application bank. |
| DFU staging area | 176K | `0x000CA000` | Where new stage2 and net core images are staged. |

The memory map also holds the state, journal, manufacturing, and settings pages.

## Supported features

The bootloader is compatible with USB DFU 1.1 and exposes three alt interfaces:

| Alt | Target | Used for |
|---|---|---|
| 0 | Inactive app bank | Application updates |
| 1 | Network core | Net core updates |
| 2 | Bootloader | Bootloader self-updates by swap |

On Windows, the WinUSB driver is assigned automatically. Each DFU transfer begins with the firmware-image integrity header (component, payload length, and SHA-256). The bootloader verifies the payload hash before it marks the image for boot. The header detects corruption but does not authenticate the publisher. A new stage 2 goes to the staging area, and stage 1 swaps it in on the next boot. Stage 1 swaps the old one back unless the application confirms the new one.

## DirectXIP mode

The system uses DirectXIP (eXecute-In-Place): each image runs directly from its flash slot. Application images are not swapped or copied between banks. This stage selects which bank to boot. A new image gets one trial boot. Unless the application confirms it, the next boot uses the other bank again.

Firmware image headers carry SHA-256 integrity metadata only. Hash checks detect corruption. They do not authenticate the firmware or its publisher. A signed stage1 requires physical provisioning of a different immutable stage1.

This stage2 is version 0.0.6, the first with the integrity-header image format. Stage2 releases `0.0.1` to `0.0.5` use the old flash layout (stage1 8K, stage2 44K at `0x2000`), so moving a unit from `0.0.5` or older to `0.0.6` needs a factory update over SWD. The manifest records this as `oldest_updatable_bootloader: "0.0.6"`. The application requires `0.0.6` or newer.

## DFU mode

The bootloader enters DFU mode when:

- The application requests it with `BootConfirmation::request_dfu_with` and resets.
- No valid application image exists to boot, or the boot state cannot be written.
- It could not install a network core update.

In DFU mode, the bootloader exposes a USB DFU interface, downloads new firmware to the inactive application bank or the DFU staging area, and marks the image for boot. It then resets, and the next boot starts the new firmware.

## Network core updates

The application (OTA) or this bootloader (USB DFU) writes the new image to the staging area and records it in the state page. On the next boot, this bootloader asks the [network core bootloader](../lite1-netcore-bootloader/README.md) to install it and waits for the result. After three attempts without a result, it gives up and enters DFU mode.

## Watchdog

Stage 2 starts the hardware watchdog (WDT0) with a 60-second timeout. Once started, the watchdog can't be stopped, and it keeps running after the bootloader hands over to the application.

Stage 1 could start the watchdog instead. Starting it in stage 2 means a stage2 bootloader update can change the watchdog configuration, which leaves more room for future changes.

### Application requirements

Your application must feed the watchdog, or the system resets. The watchdog is already running when the application starts, so the application only needs a handle to it.

To get a `WatchdogHandle` from the running watchdog:

```rust
// The watchdog is already running (started by bootloader)
// We just need to get a handle to feed it
use embassy_nrf::wdt::{Watchdog, Config, SleepConfig, HaltConfig};

let mut wdt_config = Config::default();
wdt_config.timeout_ticks = 32768 * 60;
wdt_config.action_during_sleep = SleepConfig::RUN;
wdt_config.action_during_debug_halt = HaltConfig::PAUSE;

let (_wdt, [wdt_handle]) = Watchdog::try_new(p.WDT0, wdt_config)
    .expect("Watchdog already running");

// Feed it periodically
wdt_handle.pet();
```

The recommended approach is to feed the watchdog from a background task:

```rust
#[embassy_executor::task]
async fn watchdog_feeder(mut wdt_handle: embassy_nrf::wdt::WatchdogHandle) {
    use embassy_time::{Duration, Timer};
    
    loop {
        wdt_handle.pet();
        Timer::after(Duration::from_secs(30)).await;
    }
}

// In your main function:
let (_wdt, [wdt_handle]) = Watchdog::try_new(p.WDT0, wdt_config)
    .expect("Watchdog already running");
spawner.spawn(watchdog_feeder(wdt_handle).expect("Failed to spawn watchdog feeder"));
```

The stage2 bootloader feeds the watchdog while it runs. Your application takes over after boot.

## Version record

The last 60 bytes of the stage2 region hold the bootloader's `bootloader_info::BootloaderInfo` record:

| Field | Content |
|---|---|
| Magic | `OBLS` (`0x4F424C53`) |
| Length | One byte |
| Version | The full version text (`ODYSSEY_COMPONENT_VERSION`), at most 52 UTF-8 bytes, zero-padded |

`build.rs` stamps the version text with `component_version_for`. A published build reports the plain Cargo version. A local or Nightly build reports a `-dev` or `-nightly` identity. `build.rs` also places the `.bootloader_info` section at the record address with a linker script, so the `.bin` image is padded to the full region.

The application reads the record and answers `PropKind::BootloaderVersion` with it. The answer is empty when the magic is missing, which means the bootloader has no record. The same text is the USB DFU firmware version.

## Building

From the repository root, run:

```bash
cargo xtask firmware lite1 build-bootloader
```

## Flashing

From the repository root, run:

```bash
cargo xtask firmware lite1 flash
```

This builds and writes the whole firmware, with stage 1 at `0x00000000` and stage 2 at `0x00008000`. See [board flashing](../README.md#board-flashing) for what it erases and for the other flash commands.

Don't write the linked file from `target/` on its own. It has no integrity header, and stage 1 doesn't start a stage 2 without one.

## See also

- [`firmware/lite1-stage1-bootloader/`](../lite1-stage1-bootloader/README.md): the first-stage bootloader.
- [`firmware/memory/memory-lite1.kdl`](../memory/memory-lite1.kdl): the complete memory layout specification.
