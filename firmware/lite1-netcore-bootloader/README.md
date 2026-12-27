# ATS Lite1 network core bootloader (nRF5340)

This bootloader runs on the network core. It installs a new network core application that the application core has staged in its own flash, and starts the network core application. The [memory map](../memory/memory-lite1.kdl) has every address and size.

## How an update works

The application core's second-stage bootloader (stage 2) and this bootloader talk through a small block of shared RAM, described in [`nrf5340-pcd`](../nrf5340-pcd/src/lib.rs). BLE uses the same RAM for its messages, but not while a bootloader runs.

1. The tracker's application or stage 2 writes the image to the `dfu` region of the application core's flash.
2. At the next reset, stage 2 writes a command with the address and the size of the image to the shared RAM, and starts the network core.
3. This bootloader copies the image into the `netcore_primary` region and compares the copy with the source.
4. It writes the result to the shared RAM. After a successful copy it waits, and stage 2 stops the network core.

Without a command, or after a failed copy, this bootloader starts the network core application.

It write-protects its own flash and, before it starts the application, the application's flash. The locks last until the next reset. Lite1's stage 1 holds the SHA-256 of this bootloader, and provisioning refuses a pair that does not match.

## Building

From the repository root, run:

```bash
cargo xtask firmware lite1 build-netcore-bootloader
```

## Flashing

From the repository root, run:

```bash
cargo xtask firmware lite1 flash
```

This builds and writes the whole firmware. See [board flashing](../README.md#board-flashing) for what it erases and for the other flash commands.

## See also

- [`firmware/lite1-bootloader/`](../lite1-bootloader/README.md): the application core's second-stage bootloader.
