//! Device side of the radio firmware update (OTA): the transport-independent state machine that
//! turns request frames into staged flash images and, on `Commit`, into a boot-time activation.
//!
//! # End-to-end flow
//!
//! 1. **Host sender.** `crates/odyssey-hub-server/src/firmware/ota.rs` reads the status, picks the
//!    images that apply (bootloader or net core first, then application), and sends `Begin`, `Data` chunks and
//!    `Commit` through its `OtaTransport`. Chunks are sized to the link: 240 bytes on the packet
//!    link, 12 bytes on the marker GATT link. After `Commit` it waits for the device to
//!    reconnect with the new versions and requests confirmation of an application trial.
//! 2. **Wire format.** Frames and the 9-byte status are defined in
//!    `crates/odyssey-protocol/src/ota.rs`. Every request gets one status reply.
//! 3. **Transport.** Three routes reach a device. All of them carry one frame per exchange and
//!    never overlap two exchanges:
//!    - Trackers (lite1, legacy-atslite): an `OtaRequest` packet over the BLE packet link,
//!      answered by an `OtaStatus` packet. The hub side is
//!      `crates/odyssey-hub-server/src/device_tasks/handler/commands.rs`; the firmware side is
//!      the `OtaRequest` branch in `firmware/atslite-common/src/object_mode.rs` (and
//!      `firmware/legacy-common/src/object_mode.rs`), which hands the frame to
//!      `ota_channel::OtaHandle::request`.
//!    - Marker board over the system Bluetooth stack: the hub writes the OTA GATT characteristic
//!      with a write-with-response, then reads it for the status
//!      (`crates/odyssey-hub-server/src/accessories/transport.rs`). The characteristic is served
//!      by `session` in `firmware/marker-control-board/src/ble.rs`.
//!    - Marker board through a dongle: a keyed `MarkerOta` request performs the GATT write
//!      and read and returns the status in the reply (`firmware/dongle-fw/src/ble/accessories.rs`).
//! 4. **[`Receiver`].** `firmware/better-ota/src/receiver.rs` decodes the frame, enforces order
//!    (`Begin`, contiguous `Data`, then `Commit`), checks CRC-32 against flash readback while it
//!    hashes the same readback with SHA-256, and asks [`Slots`] to validate target-specific image
//!    constraints. On `Commit` the receiver builds the integrity header itself (component from
//!    [`Slots::component`], size from `Begin`, the readback SHA-256) and hands it to
//!    [`Slots::write_header`] before the activation is recorded. The header detects corruption;
//!    it does not authenticate firmware, and the radio protocol (version 1) carries no signature.
//! 5. **[`Slots`] backends.** One per board, each owning the flash layout:
//!    - `FlashSlots` in `firmware/atslite-common/src/ota.rs` (lite1 and legacy-atslite). It writes
//!      the application into the inactive bank and the net core or the bootloader into the DFU
//!      staging region, which only one of them can occupy per session.
//!      `ota-channel` owns the `Receiver` and request/reply channels independently of that
//!      nRF5340 backend.
//!    - `MarkerSlots` in `firmware/marker-control-board/src/ble.rs`. It writes the application
//!      into the DFU partition and has no net core.
//! 6. **Commit.** `Slots::commit` records the activation in flash. On trackers
//!    `better_boot::write_ota_state` (`firmware/better-boot/src/lib.rs`) rewrites the boot-state
//!    page: the pending application slot, the net core record the bootloader installs from, and
//!    the boot magic. A staged bootloader also gets the stage1 swap magic, so stage1 swaps it in
//!    on trial and reverts if it never confirms. The marker board instead asks the task
//!    in `firmware/marker-control-board/src/main.rs` to call embassy-boot's `mark_updated`.
//! 7. **Reset and bootloader.** `Receiver::handle` returns [`Action::Reset`] only after a
//!    successful commit. The transport sends the status reply first and then resets the device.
//!    The bootloader (`firmware/lite1-bootloader`, `firmware/legacy-atslite-bootloader`,
//!    `firmware/marker-control-board-bootloader`) validates the pending image and boots it. The
//!    tracker bootloaders (`better_boot::select_boot_slot`) and the marker bootloader (embassy-boot)
//!    fall back to the previous image if the new one never confirms the boot.
//!
//! The crate names no flash driver, executor or transport, so the receiver tests run on the host
//! and the hub-server tests drive the real `Receiver` against the real sender.

#![no_std]
#[cfg(test)]
extern crate std;

mod receiver;

pub use receiver::{Action, Receiver, Slots, Staged};

/// Time allowed for the updater to reconnect and approve an application trial.
pub const HOST_CONFIRM_TIMEOUT_SECS: u64 = 90;

const TRIAL_TAG: u32 = u32::from_le_bytes(*b"HOST");

/// Whether OTA installed this image. Only meaningful while the bootloader reports a trial.
#[cfg(target_os = "none")]
pub fn host_trial() -> bool {
    unsafe extern "C" {
        static __ota_trial: u32;
    }
    // SAFETY: trial.x reserves this aligned flash word immediately after the image.
    unsafe { core::ptr::read_volatile(&raw const __ota_trial) == TRIAL_TAG }
}
