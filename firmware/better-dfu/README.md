# embassy-usb-dfu

The crate implements the USB DFU 1.1 protocol. The `dfu` and `application` features select the device mode.

DFU protocol mode is the `dfu` feature. It accepts `DFU_DNLOAD` when the writer supports downloads and answers `DFU_GETSTATUS`, `DFU_GETSTATE`, `DFU_ABORT`, and `DFU_CLRSTATUS`. The final manifestation status reports `dfuMANIFEST`, as table A.2.7 of USB DFU 1.1 specifies, and the device then holds `dfuMANIFEST-WAIT-RESET`. With `bitWillDetach` set, the device schedules a reset while returning that response. Otherwise, it waits for a host USB reset. `DFU_DETACH` in `dfuIDLE` stalls and reports `errSTALLEDPKT` in `dfuERROR`.

DFU runtime mode is the `application` feature. It exposes `DFU_GETSTATUS`, `DFU_GETSTATE`, and `DFU_DETACH`. DETACH enters `appDETACH`. With `bitWillDetach` set, the handler marks DFU and schedules a reset. Without it, a host USB reset within `wTimeout` marks DFU and schedules the reset. An expired host-reset request does not enter DFU.

On Cortex-M, `ResetDeferred` signals `run_reset`, which must run concurrently with USB. `run_reset` waits `USB_STATUS_GRACE_MS`, 100 ms, on an `embassy-time` timer before resetting, so USB can send the status stage. The firmware therefore needs a time driver, and a timer queue feature such as `generic-queue-8` when it runs without `embassy-executor`. The value is an assumption: twice the 50 ms that USB 2.0 section 9.2.6.4 gives a device to complete a request without a data stage. Nordic USBD provides no status-stage completion event, so this delay does not prove host acknowledgement. Hardware tests check that the host receives a successful DETACH response before the device enters DFU. Device-driven reset preserves Windows support because WinUSB cannot issue the host USB reset through `nusb`. Request handling follows the [USB DFU 1.1](https://www.usb.org/sites/default/files/DFU_1.1.pdf) state tables.

`Control` writes through a `FirmwareWriter`. `Control::new_single_bank` exposes only application alternate setting 0 and requires the specified image role when integrity checks are enabled. `Control::new` also accepts network-core and stage2 images, selected by `DfuTarget`. By default, it takes the expected role from `FirmwareWriter::component_for_target`. A writer that returns `None` accepts raw images without an integrity header.

The default `embassy-boot` feature supplies adapters for `BlockingFirmwareUpdater` and `BlockingFirmwareState`. Disable default features when supplying a writer or runtime marker without embassy-boot.

## Integrity

DFU downloads begin with a 56-byte `firmware-image` header containing image
role, payload size, and SHA-256. Receiver verifies header and exact
payload bytes before activation. Header detects truncation and corruption; it
does not authenticate firmware or protect against an attacker replacing both
header and payload.

Already-deployed signature-enforcing bootloaders cannot accept this unsigned
format. They need physical reprovisioning before installing unsigned releases.
Bootloaders whose writer returns `None` from `component_for_target` accept raw
images.
