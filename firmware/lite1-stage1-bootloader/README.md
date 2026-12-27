# ATS Lite1 stage1 bootloader (nRF5340)

The first bootloader that runs on the application core. It keeps the second-stage bootloader (stage 2) working and starts it. Stage 2 picks the application bank and serves USB DFU.

An update never replaces stage 1. The [memory map](../memory/memory-lite1.kdl) has every address and size.

## Boot process

On every boot, stage 1:

1. Holds the network core in reset.
2. Runs a SHA-256 self-test.
3. Lets `embassy-boot` finish a swap. When a new stage 2 is staged in the `dfu` region, it swaps the new one with the old one. When a swapped stage 2 was never confirmed, it swaps the old one back.
4. Checks the header, the SHA-256, the padding and the vector table of stage 2 with `lite1_boot::verify_slot`.
5. Locks its own flash and its first RAM region until the next reset.
6. Jumps to stage 2.

A failed check resets the device. After three failures in a row, stage 1 halts until the next reset or power cycle.

The SHA-256 detects corruption. It does not authenticate the firmware or its publisher. A signed stage1 requires physical provisioning of a different immutable stage1. Existing signature-enforcing stage1 batches cannot boot unsigned images.

Stage 1 also holds the SHA-256 of the net core bootloader it was built with. Provisioning refuses any other net core bootloader.

## How an update is confirmed

The application confirms two things in one step, `BootConfirmation::mark_booted` in [`lite1-boot-api`](../lite1-boot-api/src/lib.rs): stage 2 to stage 1, and its own bank to stage 2. Until then, a reset brings the previous image back. `atslite_common::ota::task` in [`atslite-common/src/ota.rs`](../atslite-common/src/ota.rs) calls it once tracking and Bluetooth have started. For an image that came through the application (OTA), it first waits for the host to confirm the update.

## Building

From the repository root, run:

```bash
cargo xtask firmware lite1 build-stage1
```

## Flashing

From the repository root, run:

```bash
cargo xtask firmware lite1 flash
```

This builds and writes the whole firmware. See [board flashing](../README.md#board-flashing) for what it erases and for the other flash commands.

## See also

- [`firmware/lite1-bootloader/`](../lite1-bootloader/README.md): the second-stage bootloader.
- [`firmware/lite1-boot/`](../lite1-boot/src/lib.rs): the image checks.
