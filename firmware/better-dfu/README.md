# embassy-usb-dfu

An implementation of the USB DFU 1.1 protocol using embassy-boot. It has 2 components, and the feature you enable picks which one you get.

DFU protocol mode is the `dfu` feature. This is the transfer phase of the DFU protocol as described by the USB IF. It supports `DFU_DNLOAD` requests if marked by the user, and it resets the chip on its own once a DFU transaction has completed. `DFU_GETSTATUS`, `DFU_GETSTATE`, `DFU_ABORT`, and `DFU_CLRSTATUS` are answered with no user intervention.

DFU runtime mode is the `application` feature. With it your USB device exposes a DFU interface. That tells the host the device can DFU over USB, and it lets the host reset the device into its bootloader to complete a DFU operation. Runtime mode supports `DFU_GETSTATUS` and `DFU_DETACH`. When the device sees a detach/reset as described by the standard, it writes a new DFU magic number into the bootloader state in flash and resets the system.

`Control` writes through one `FirmwareWriter`. `Control::new_single_bank` uses
embassy-boot's `BlockingFirmwareUpdater` for a scratch-swap layout and requires
the given image role; a dual-bank bootloader passes its own writer to
`Control::new`, which also receives net-core and stage2 images by `DfuTarget`.
Each writer picks the header role per target in
`FirmwareWriter::component_for_target`. It returns `None` for a raw image path
(no header, no verifier); `BlockingFirmwareUpdater` does, so a bootloader built
on `Control::new` with it still accepts raw `.bin` uploads.

## Integrity

DFU downloads begin with a 56-byte `firmware-image` header containing image
role, payload size and SHA-256. Receiver verifies header and exact
payload bytes before activation. Header detects truncation and corruption; it
does not authenticate firmware or protect against an attacker replacing both
header and payload.

Already-deployed signature-enforcing bootloaders cannot accept this unsigned
format. They need physical reprovisioning before installing unsigned releases.
Bootloaders whose writer returns `None` from `component_for_target` accept raw
images.
