# Legacy VM bootloader (nRF52840)

The bootloader talks to flash through `embassy-boot`.

## Flashing

From the repository root, run:

```bash
cargo xtask firmware legacy-vm flash
```

This builds and writes the bootloader together with the application. See [board flashing](../README.md#board-flashing) for what it erases and for the other flash commands.
