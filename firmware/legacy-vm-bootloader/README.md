# Legacy VM bootloader (nRF52840)

The bootloader talks to flash through `embassy-boot`.

## Flashing

From the repository root, run:

```bash
cargo xtask firmware legacy-vm flash
```

This builds and writes the bootloader together with the application. See [board flashing](../README.md#board-flashing) for what it erases and for the other flash commands.

## USB DFU

The bootloader takes one image over USB DFU: the application, behind an [integrity header](../firmware-image/README.md) with the role `LegacyVmApp`. It refuses a file without that header, one for another board or part, and one that doesn't fit. Version 0.1.1 and older take any file as the application.

The legacy VM application has no command that starts DFU, so update a unit with a debug probe.
