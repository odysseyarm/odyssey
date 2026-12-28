//! USB DFU-only peripherals and bootloader recovery entries without hub protocol handlers.

use std::collections::{HashMap, HashSet};

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_usb::find::{DFU_CLASS, DFU_SUBCLASS, Kind, UsbDevice};
use tracing::{debug, info, warn};

use super::direct_usb::Probed;
use super::{PresentUsbDevices, UsbDeviceManager, read_firmware_identity, usb_id};
use crate::device_list::Finder;
use crate::device_tasks::context::DeviceAddress;
use crate::device_tasks::messages::Message;

const DFU_PROTOCOL_RUNTIME: u8 = 0x01;

impl UsbDeviceManager {
    /// Lists a unit that failed to connect if it is sitting in its bootloader, so it can still be
    /// updated, or if the system doesn't let us open it.
    pub(super) async fn on_unconnectable_usb_device(
        &mut self,
        device: &UsbDevice,
        direct_usb_id: &str,
        connect_error: &odyssey_usb::Error,
    ) {
        debug!("Failed to connect to USB device: {connect_error}");
        // A running handler has this USB device's interface claimed, so the connect
        // failure is expected and the unit is not in its bootloader.
        if let Some(existing_uuid) = self.direct_usb_id_to_uuid.get(direct_usb_id)
            && self.device_handles.running(*existing_uuid).is_some()
        {
            return;
        }
        if let odyssey_usb::Error::Refused(refusal) = connect_error {
            self.on_refused_usb_device(device, direct_usb_id, *refusal)
                .await;
            return;
        }
        if device.kind() != Kind::Bootloader {
            return;
        }
        self.track_dfu_device(device, direct_usb_id, None, None)
            .await;
    }

    /// Reads a marker control board's version, unless it is listed already.
    pub(super) fn on_marker_control_board(
        &mut self,
        board: &UsbDevice,
        present: &mut PresentUsbDevices,
    ) {
        let usb_id = usb_id(board);
        if self.dfu_devices.contains_key(&usb_id) {
            present.dfu_ids.insert(usb_id);
            return;
        }
        if board.kind() == Kind::Bootloader || has_dfu_runtime(board.info()) {
            let board = board.clone();
            self.probes.start(&usb_id, async move {
                // Only a refusal matters. A board whose version can't be read is listed as well.
                if let Err(error) = board.info().open().await
                    && let error @ odyssey_usb::Error::Refused(_) = error.into()
                {
                    return Probed::Unconnectable {
                        device: board,
                        error,
                    };
                }
                Probed::MarkerControlBoard {
                    firmware_identity: read_firmware_identity(board.info()).await,
                    board,
                }
            });
        }
    }

    pub(super) async fn on_marker_control_board_read(
        &mut self,
        board: &UsbDevice,
        usb_id: &str,
        firmware_identity: Option<FirmwareVersion>,
    ) {
        let application_version = (board.kind() != Kind::Bootloader).then(|| {
            firmware_identity
                .and_then(|version| version.known().map(|version| version.core))
                .unwrap_or([0; 3])
        });
        self.track_dfu_device(board, usb_id, application_version, firmware_identity)
            .await;
    }

    /// `None` means bootloader. Runtime-only peripherals report their application version.
    async fn track_dfu_device(
        &mut self,
        device: &UsbDevice,
        direct_usb_id: &str,
        application_version: Option<[u32; 3]>,
        firmware_identity: Option<FirmwareVersion>,
    ) {
        let pid = device.info().product_id();
        let Some(uuid) = self.bootloader_uuid(device) else {
            warn!(
                "DFU device PID 0x{:04x} reports no usable serial and was not seen before — cannot surface for update",
                pid
            );
            return;
        };

        let already_tracked = self.device_handles.running(uuid).is_some()
            || self.dfu_devices.values().any(|known| known.uuid == uuid);
        if already_tracked {
            return;
        }

        info!("Surfacing USB DFU device {:02x?} (PID 0x{:04x})", uuid, pid);
        let entry = Device {
            dfu: if application_version.is_some() {
                DfuMode::Application
            } else {
                DfuMode::Bootloader
            },
            firmware_identity: firmware_identity.unwrap_or_default(),
            firmware_version: application_version.unwrap_or([0, 0, 0]),
            ..cable_entry(device, uuid)
        };
        self.dfu_devices
            .insert(direct_usb_id.to_owned(), entry.clone());
        self.context
            .send_message(Message::Found(Finder::Cable, entry))
            .await;
    }

    /// The UUID a bootloader goes by. The serial number encodes it in both modes.
    pub(super) fn bootloader_uuid(&self, device: &UsbDevice) -> Option<DeviceAddress> {
        if let Some(uuid) = device.uuid() {
            return Some(uuid);
        }
        // Bootloaders that predate per-device serials cannot identify themselves. Prefer the
        // device last seen under this product id. A device that has been in the bootloader
        // since before the app started has never been seen, so it gets a stand-in instead.
        // That is the only way it reaches the device list and therefore the only way it can
        // be recovered.
        if !crate::migration::is_placeholder_serial(device.info().serial_number()) {
            return None;
        }
        let pid = device.info().product_id();
        self.last_uuid_by_pid
            .get(&pid)
            .copied()
            .or_else(|| crate::migration::recovery_uuid(pid))
    }

    /// Removes DFU-only entries whose USB device is no longer present.
    pub(super) async fn reconcile_dfu_disconnects(&mut self, present: &PresentUsbDevices) {
        for device in take_missing(&mut self.dfu_devices, &present.dfu_ids) {
            info!(
                "DFU device missing from scan, disconnecting: uuid={:02x?}",
                device.uuid
            );
            self.context
                .send_message(Message::Lost(Finder::Cable, device.uuid))
                .await;
        }
    }
}

/// The device-list entry of a device on a USB cable that only the system told us about.
pub(super) fn cable_entry(device: &UsbDevice, uuid: DeviceAddress) -> Device {
    Device {
        uuid,
        transport: Transport::Usb,
        control: false,
        dfu: DfuMode::None,
        auto_transport: false,
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0; 3],
        events_transport: EventsTransport::Wired,
        events_connected: false,
        product_id: device.product() as u16,
        name: Device::name_bytes(device.info().product_string().unwrap_or("")),
        netcore_known: false,
        netcore_version: FirmwareVersion::default(),
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
        availability: odyssey_hub_common::device::DeviceAvailability::default(),
    }
}

/// Takes out the entries whose USB device is gone and returns the units that left with them. One
/// that restarted is already there with another USB id.
fn take_missing(
    listed: &mut HashMap<String, Device>,
    present_ids: &HashSet<String>,
) -> Vec<Device> {
    let mut gone: Vec<Device> = listed
        .extract_if(|id, _| !present_ids.contains(id))
        .map(|(_, device)| device)
        .collect();
    gone.retain(|gone| !listed.values().any(|device| device.uuid == gone.uuid));
    gone
}

/// An application that takes a detach into its bootloader.
fn has_dfu_runtime(dev_info: &nusb::DeviceInfo) -> bool {
    dev_info.interfaces().any(|interface| {
        interface.class() == DFU_CLASS
            && interface.subclass() == DFU_SUBCLASS
            && interface.protocol() == DFU_PROTOCOL_RUNTIME
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_list::tests::device;

    fn listed(uuid: DeviceAddress) -> Device {
        Device {
            uuid,
            gate: DeviceGate::UpdateRequired,
            ..device(0)
        }
    }

    #[test]
    fn a_unit_that_restarted_stays_listed_under_its_new_usb_id() {
        const RESTARTED: DeviceAddress = [1; 6];
        const UNPLUGGED: DeviceAddress = [2; 6];
        let mut devices = HashMap::from([
            ("old".to_owned(), listed(RESTARTED)),
            ("new".to_owned(), listed(RESTARTED)),
            ("other".to_owned(), listed(UNPLUGGED)),
        ]);
        let present = HashSet::from(["new".to_owned()]);
        let gone = take_missing(&mut devices, &present);
        assert_eq!(gone, [listed(UNPLUGGED)]);
        assert!(devices.keys().eq(["new"]));
        assert_eq!(
            take_missing(&mut devices, &HashSet::new()),
            [listed(RESTARTED)]
        );
    }
}
