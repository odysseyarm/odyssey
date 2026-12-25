//! USB DFU-only peripherals and bootloader recovery entries without hub protocol handlers.

use std::collections::{HashMap, HashSet};

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use tracing::{info, warn};

use super::direct_usb::Probed;
use super::{PresentUsbDevices, UsbDeviceManager, read_firmware_identity, usb_id};
use crate::device_tasks::context::DeviceAddress;
use crate::device_tasks::messages::{DeviceChannels, Message};
use crate::firmware::{DFU_CLASS, DFU_PROTOCOL_DFU_MODE, DFU_SUBCLASS};

const DFU_PROTOCOL_RUNTIME: u8 = 0x01;

impl UsbDeviceManager {
    /// Lists a unit that failed to connect, so it can still be updated, if it really is
    /// sitting in its bootloader.
    pub(super) async fn on_unconnectable_usb_device(
        &mut self,
        dev_info: &nusb::DeviceInfo,
        direct_usb_id: &str,
        connect_error: &odyssey_usb::Error,
    ) {
        tracing::debug!("Failed to connect to USB device: {}", connect_error);
        // A running handler has this USB device's interface claimed, so the connect
        // failure is expected and the unit is not in its bootloader.
        if let Some(existing_uuid) = self.direct_usb_id_to_uuid.get(direct_usb_id)
            && self.device_handles.lock().await.contains_key(existing_uuid)
        {
            return;
        }
        if !is_in_bootloader(dev_info) {
            return;
        }
        self.track_dfu_device(dev_info, direct_usb_id, None, None)
            .await;
    }

    /// Reads a marker control board's version, unless it is listed already.
    pub(super) fn on_marker_control_board(
        &mut self,
        dev_info: &nusb::DeviceInfo,
        present: &mut PresentUsbDevices,
    ) {
        let usb_id = usb_id(dev_info);
        if self.dfu_devices.contains_key(&usb_id) {
            present.dfu_ids.insert(usb_id);
            return;
        }
        if is_in_bootloader(dev_info) || has_dfu_runtime(dev_info) {
            let info = dev_info.clone();
            self.probes.start(&usb_id, async move {
                Probed::MarkerControlBoard {
                    firmware_identity: read_firmware_identity(&info).await,
                    info,
                }
            });
        }
    }

    pub(super) async fn on_marker_control_board_read(
        &mut self,
        dev_info: &nusb::DeviceInfo,
        usb_id: &str,
        firmware_identity: Option<FirmwareVersion>,
    ) {
        let application_version = (!is_in_bootloader(dev_info)).then(|| {
            firmware_identity
                .and_then(|version| version.known().map(|version| version.core))
                .unwrap_or([0; 3])
        });
        self.track_dfu_device(dev_info, usb_id, application_version, firmware_identity)
            .await;
    }

    /// `None` means bootloader. Runtime-only peripherals report their application version.
    async fn track_dfu_device(
        &mut self,
        dev_info: &nusb::DeviceInfo,
        direct_usb_id: &str,
        application_version: Option<[u32; 3]>,
        firmware_identity: Option<FirmwareVersion>,
    ) {
        let pid = dev_info.product_id();
        let Some(uuid) = self.bootloader_uuid(dev_info) else {
            warn!(
                "DFU device PID 0x{:04x} reports no usable serial and was not seen before — cannot surface for update",
                pid
            );
            return;
        };

        let already_tracked = self.device_handles.lock().await.contains_key(&uuid)
            || self.dfu_devices.values().any(|known| known.uuid == uuid);
        if already_tracked {
            return;
        }

        info!("Surfacing USB DFU device {:02x?} (PID 0x{:04x})", uuid, pid);
        let entry = Device {
            uuid,
            transport: Transport::Usb,
            control: false,
            dfu: if application_version.is_some() {
                DfuMode::Application
            } else {
                DfuMode::Bootloader
            },
            auto_transport: false,
            firmware_identity: firmware_identity.unwrap_or_default(),
            firmware_version: application_version.unwrap_or([0, 0, 0]),
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: if application_version.is_some() {
                pid
            } else {
                crate::firmware::app_pid(pid)
            },
            name: Device::name_bytes(dev_info.product_string().unwrap_or("")),
            netcore_known: false,
            netcore_version: FirmwareVersion::default(),
            bootloader_version: FirmwareVersion::default(),
            gate: DeviceGate::None,
            availability: odyssey_hub_common::device::DeviceAvailability::default(),
        };
        self.dfu_devices
            .insert(direct_usb_id.to_owned(), entry.clone());
        self.context
            .send_message(Message::Connect(entry, DeviceChannels { commands: None }))
            .await;
    }

    /// The UUID a bootloader goes by. The serial number encodes it in both modes.
    pub(super) fn bootloader_uuid(&self, dev_info: &nusb::DeviceInfo) -> Option<DeviceAddress> {
        use crate::device_tasks::usb_probe::uuid_from_usb_serial;

        if let Some(uuid) = uuid_from_usb_serial(dev_info.serial_number()) {
            return Some(uuid);
        }
        // Bootloaders that predate per-device serials cannot identify themselves. Prefer the
        // device last seen under this product id. A device that has been in the bootloader
        // since before the app started has never been seen, so it gets a stand-in instead.
        // That is the only way it reaches the device list and therefore the only way it can
        // be recovered.
        if !crate::migration::is_placeholder_serial(dev_info.serial_number()) {
            return None;
        }
        let pid = dev_info.product_id();
        self.last_uuid_by_pid
            .get(&pid)
            .copied()
            .or_else(|| crate::migration::recovery_uuid(dev_info.vendor_id(), pid))
    }

    /// Removes DFU-only entries whose USB device is no longer present.
    pub(super) async fn reconcile_dfu_disconnects(&mut self, present: &PresentUsbDevices) {
        for device in take_missing(&mut self.dfu_devices, &present.dfu_ids) {
            info!(
                "DFU device missing from scan, disconnecting: uuid={:02x?}",
                device.uuid
            );
            self.context.send_message(Message::Disconnect(device)).await;
        }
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

/// An application-mode ATS Lite also exposes a class 0xFE interface, for the DFU *runtime*
/// descriptor it uses to accept a detach, so the class alone says nothing: only protocol
/// 0x02 means the bootloader is running.
fn is_in_bootloader(dev_info: &nusb::DeviceInfo) -> bool {
    dev_info.interfaces().any(|interface| {
        interface.class() == DFU_CLASS
            && interface.subclass() == DFU_SUBCLASS
            && interface.protocol() == DFU_PROTOCOL_DFU_MODE
    })
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::DeviceAvailability;

    use super::*;

    fn listed(uuid: DeviceAddress) -> Device {
        Device {
            uuid,
            transport: Transport::Usb,
            control: false,
            dfu: DfuMode::Application,
            auto_transport: false,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0, 1, 0],
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0x5211,
            name: Device::name_bytes(""),
            netcore_known: false,
            netcore_version: FirmwareVersion::default(),
            bootloader_version: FirmwareVersion::default(),
            gate: DeviceGate::UpdateRequired,
            availability: DeviceAvailability::default(),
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
