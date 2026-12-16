# ATS Lite1 stage1 bootloader (nRF5340)

The first-stage (stage 1) bootloader for the ATS Lite1 implements the A/B DirectXIP (eXecute-In-Place) boot logic.

## Flash layout

> [!IMPORTANT]
> The addresses and sizes on this page predate the current Lite1 layout (stage1 32 KiB, stage2 64 KiB at `0x8000`, two 352 KiB application banks). The [memory map](../memory/memory-lite1.kdl) is the source of truth for every address and size.

The ATS Lite1 boots through two bootloader stages in A/B DirectXIP mode. The application core's flash is laid out as follows:

```
┌─────────────────────────────────────────────────────────┐
│ Flash Memory Layout (Application Core)                  │
├─────────────────────────────────────────────────────────┤
│ 0x00000000 - 0x00001FFF │ Stage 1 Bootloader (8K)       │
│ 0x00002000 - 0x00005FFF │ Stage 2 Bootloader (16K)      │
│ 0x00006000 - 0x00006FFF │ Bootloader State (4K)         │
│ 0x00007000 - 0x0005BFFF │ Application Flash (340K)      │
│ 0x0005C000 - 0x000B1FFF │ DFU Slot (344K)               │
│ 0x000B2000 - 0x000B8FFF │ Settings (28K)                │
└─────────────────────────────────────────────────────────┘
```

## What is A/B DirectXIP?

A/B DirectXIP combines two features. DirectXIP (eXecute-In-Place) means applications run directly from flash, without being copied to RAM or to another slot. A/B slots means there are two firmware slots, and each can boot on its own.

### The two slots

- Slot A (0x00007000, 340K) is the primary application slot.
- Slot B (0x0005C000, 344K) is the update or alternate slot.

### How it works

1. Firmware is downloaded to the inactive slot. It must be built for that slot's address.
2. The boot state is updated to try the new slot.
3. The device resets and boots from the new slot.
4. If the application confirms the boot, the update succeeded and the new slot becomes active.
5. If the application doesn't confirm the boot, the bootloader automatically rolls back to the previous slot after 1 failed boot.

### Benefits

Boot is fast: there is nothing to copy, so the bootloader validates the image and jumps to it. Updates are safe because a new image that fails is rolled back automatically. The previous image stays intact during an update, so the device is always bootable. Flash wear stays low because nothing is swapped.

### Trade-offs

Every release needs two builds, because firmware must be built for both slot addresses. Flash usage is also larger, because both slots need space.

## Boot process

On every boot, the first-stage bootloader does the following:

1. Reads the boot state from flash (0x00006000). The boot state records which slot is active, whether a pending update is waiting to be tried, and how many boot attempts there have been.
2. Tries the pending slot, if it differs from the active slot. This is a trial boot, and it increments the boot counter.
3. Checks the boot counter. If `boot_counter >= 2`, it rolls back to the other slot. This prevents infinite boot loops.
4. Tries the active slot. This is the normal boot, from the last confirmed working slot.
5. Falls back to the other slot if the active slot fails.
6. Falls back to stage 2. The second-stage bootloader boots for recovery or DFU.

## Boot state tracking

The bootloader keeps its state in the BOOTLOADER_STATE partition (0x00006000):

```rust
struct BootState {
    magic: u32,          // 0xB00710AD
    active_slot: u8,     // Last confirmed working slot (0 or 1)
    pending_slot: u8,    // Slot to try on next boot
    boot_counter: u8,    // Incremented on boot, cleared on confirm
    _reserved: u8,
}
```

### Boot counter rollback

| `boot_counter` | Meaning |
|---|---|
| `0` | Fresh boot or confirmed boot |
| `1` | First boot attempt (normal) |
| `>= 2` | The application failed to confirm, so the bootloader rolls back |

## Image validation

The bootloader boots an image only if it passes these checks:

- The magic number is `0x77c2_95f3`, which is compatible with embassy-boot.
- The image is not marked `BOOT_FLAG_BAD`. Marked images are skipped.
- The vector table is valid: the stack pointer is in RAM and the reset vector has the Thumb bit set.

Slot SHA-256 and vector checks detect corruption. They do not authenticate the firmware or its publisher. A signed stage1 requires physical provisioning of a different immutable stage1. Existing signature-enforcing stage1 batches cannot boot unsigned images.

## Application integration

Your application must call `BootConfirmation::confirm_boot()` after it initializes successfully:

```rust
use atslite_boot_api::BootConfirmation;

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let p = embassy_nrf::init(Default::default());
    
    // Initialize your app...
    
    // Confirm boot is successful (prevents rollback)
    BootConfirmation::confirm_boot(p.NVMC).unwrap();
    
    // Rest of your app...
}
```

### Firmware update process

To install an update, the application writes the new image to the update slot, marks that slot for boot, and resets the device:

```rust
// 1. Get the update slot address
let update_addr = BootConfirmation::get_update_slot_address();

// 2. Write new firmware to update slot (built for that address!)
write_firmware_to_flash(update_addr, new_firmware_data);

// 3. Mark update slot for boot
BootConfirmation::mark_other_slot_for_boot(nvmc).unwrap();

// 4. Reset device
cortex_m::peripheral::SCB::sys_reset();
```

## Building firmware for both slots

Every firmware release needs two builds, one for each slot:

```bash
# Build for Slot A (0x00007000)
SLOT_ADDR=0x00007000 cargo build --release
mv target/release/app app-v1.0.0-slotA.bin

# Build for Slot B (0x0005C000)  
SLOT_ADDR=0x0005C000 cargo build --release
mv target/release/app app-v1.0.0-slotB.bin
```

Your linker script should use `$SLOT_ADDR` to set the correct flash origin.

## Network core updates

DirectXIP mode rules out the traditional swap mechanism for net core updates, so the application firmware updates the network core. Updates are sent over IPC (Inter-Process Communication) through shared memory regions. The application can write directly to net core flash or use RAM boot.

For reference on network core IPC update mechanisms, see the Zephyr MCUboot documentation.

## Size constraints

The first-stage bootloader must fit in 8KB (0x2000 bytes). It fits today with LTO enabled (`lto = 'fat'`), size optimization (`opt-level = 'z'`), and minimal dependencies. It has no USB and no DFU protocol.

## Building

From the repository root, run:

```bash
cargo xtask firmware lite1 build-stage1
```

## Flashing

Flash the bootloader to address 0x00000000:

```bash
probe-rs download --chip nRF5340_xxAA --format Bin firmware/lite1-stage1-bootloader/target/thumbv8m.main-none-eabihf/release/lite1-stage1-bootloader 0x00000000
```

Or use `cargo flash`:
```bash
cargo flash --release --chip nRF5340_xxAA
```

## See also

- [`firmware/lite1-bootloader/`](../lite1-bootloader/README.md): the second-stage bootloader, with the DFU functionality.
- [`firmware/memory/memory-lite1.kdl`](../memory/memory-lite1.kdl): the complete memory layout specification.
