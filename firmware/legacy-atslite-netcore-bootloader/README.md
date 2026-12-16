# Legacy ATS Lite network core bootloader (nRF5340)

This bootloader runs on the network core. It receives firmware updates over IPC from the application core's second-stage bootloader.

## Architecture

The application core's bootloader runs on every boot, but this one does not. On a normal boot, the application core boots and then starts the network core application directly. The network core bootloader runs only in DFU mode, where the application core's second-stage bootloader drives it:

1. The second-stage bootloader receives network core firmware over USB DFU.
2. It starts the network core bootloader.
3. It sends the firmware over IPC to the network core bootloader.
4. The network core bootloader writes the firmware to flash and boots it.

## Why this design?

On the nRF5340, the two cores communicate over IPC, and the application core controls when the network core starts. A DFU therefore begins on the application core. Its bootloader enters DFU mode over USB. When network core firmware arrives, it starts the net core bootloader. The net core bootloader listens on IPC while the application core sends firmware chunks through shared memory (ICMSG_RX and ICMSG_TX). The net core bootloader writes the chunks to flash, then reboots.

## IPC communication

The bootloader uses the same shared memory regions as BLE. BLE does not use them while a bootloader runs.

| Region | Address | Size | Use |
|---|---|---|---|
| ICMSG_RX | 0x20070000 | 8K | Receives firmware from the application core |
| ICMSG_TX | 0x20078000 | 8K | Sends acknowledgments to the application core |

For an IPC usage example, see [`firmware/atslite-common/src/ble/host/mod.rs`](../atslite-common/src/ble/host/mod.rs).

## Memory layout

> [!IMPORTANT]
> This diagram is out of date. The [memory map](../memory/memory-atslite.kdl) has the current network core layout: a 60 KiB bootloader and a 172 KiB application, with no DFU slot on the network core.

The network core flash is laid out as follows:

```
Network Core Flash (256K @ 0x01000000):
├── 0x01000000 - 0x01001FFF │ Net Core Bootloader (8K)
├── 0x01002000 - 0x0101DFFF │ Net Core Application (120K)
└── 0x0101E000 - 0x01039FFF │ Net Core DFU Slot (120K)
```

## Boot flow

On boot, the network core bootloader:

1. Checks the DFU slot (0x0101E000) and boots it if it is valid and marked.
2. Checks the App slot (0x01002000) and boots it if it is valid.
3. Otherwise, waits for an IPC firmware update from the application core.

## Implementation status

Basic boot selection and image validation are done. IPC firmware reception is still a placeholder and needs a full implementation. NVMC flash writing also needs to be implemented.

## Building

From the repository root, run:

```bash
cargo xtask firmware legacy-atslite build-netcore-bootloader
```

## Flashing

Flash the bootloader to the network core at 0x01000000:

```bash
probe-rs download --chip nRF5340_xxAA_net --format Bin firmware/legacy-atslite-netcore-bootloader/target/thumbv8m.main-none-eabi/release/legacy-atslite-netcore-bootloader 0x01000000
```

## See also

- [`firmware/legacy-atslite-bootloader/`](../legacy-atslite-bootloader/README.md): the application core's second-stage bootloader, which controls net core boot.
- [`firmware/atslite-common/src/ble/host/mod.rs`](../atslite-common/src/ble/host/mod.rs): an IPC usage example.
- [`firmware/memory/memory-atslite.kdl`](../memory/memory-atslite.kdl): the memory layout.
