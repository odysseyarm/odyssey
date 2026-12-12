//! How the app names a device or a Bluetooth address.

use odyssey_hub_client::client::DongleState;
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode};

const PRODUCT_ID_ATS_VM: u16 = 0x520F;
const PRODUCT_ID_ATS_LITE: u16 = 0x5210;
const PRODUCT_ID_ATS_LITE1: u16 = 0x5211;
const PRODUCT_ID_DONGLE: u16 = 0x5212;
const PRODUCT_ID_MARKER_CONTROL_BOARD: u16 = 0x5213;

/// The product's name for its USB product id.
pub(crate) fn device_type(device: &Device) -> &'static str {
    match device.product_id {
        PRODUCT_ID_ATS_VM => "ATS VM",
        PRODUCT_ID_ATS_LITE => "ATS Lite",
        PRODUCT_ID_ATS_LITE1 => "ATS Lite1",
        PRODUCT_ID_DONGLE => "Odyssey Dongle",
        PRODUCT_ID_MARKER_CONTROL_BOARD => "Marker Control Board",
        _ => "Unknown",
    }
}

/// An address as colon-separated uppercase hex bytes.
pub(crate) fn format_address(address: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        address[0], address[1], address[2], address[3], address[4], address[5]
    )
}

/// The device's product, name and address, with a DFU mark for a device that
/// can only be flashed.
pub(crate) fn device_label(device: &Device) -> String {
    let addr = format_address(device.uuid);
    let device_type = device_type(device);
    let is_dfu = device.dfu != DfuMode::None && !device.control;
    let name = device.name();
    if let Some(mark) = gate_mark(device.gate) {
        format!("{device_type} [{mark}] ({addr})")
    } else if is_dfu {
        format!("{device_type} [update mode] ({addr})")
    } else if name.is_empty() {
        format!("{device_type} ({addr})")
    } else {
        format!("{device_type}: {name} ({addr})")
    }
}

fn gate_mark(gate: DeviceGate) -> Option<&'static str> {
    match gate {
        DeviceGate::None => None,
        DeviceGate::UpdateRequired => Some("needs firmware update"),
        DeviceGate::DesktopUpdateRequired | DeviceGate::Unknown => Some("update the Odyssey app"),
        DeviceGate::ConnectOverUsb => Some("plug in USB to update"),
        DeviceGate::SchemaMismatch => Some("needs update"),
    }
}

pub(crate) fn gate_message(gate: DeviceGate) -> Option<&'static str> {
    Some(match gate {
        DeviceGate::None => return None,
        DeviceGate::UpdateRequired => {
            "This device's firmware is too old for this version of the Odyssey app. Plug it in with a USB cable and update it."
        }
        DeviceGate::DesktopUpdateRequired => {
            "This device's firmware is newer than this version of the Odyssey app. Update the Odyssey app to use it."
        }
        DeviceGate::ConnectOverUsb => {
            "This device didn't answer over Bluetooth, so it can't be updated wirelessly. Plug it in with a USB cable to update it."
        }
        DeviceGate::SchemaMismatch => {
            "This device and the Odyssey app are on different versions, so tracking is off. Update the device's firmware or the Odyssey app so both are on the same release."
        }
        DeviceGate::Unknown => "Update the Odyssey app to use this device.",
    })
}

pub(crate) fn dongle_message(state: DongleState) -> Option<&'static str> {
    Some(match state {
        DongleState::Ready => return None,
        DongleState::UpdateRequired => {
            "This dongle's firmware is too old for this version of the Odyssey app. Update it from its card on the Devices page."
        }
        DongleState::DesktopUpdateRequired => {
            "This dongle's firmware is newer than this version of the Odyssey app. Update the Odyssey app to use it."
        }
        DongleState::Unknown => "Update the Odyssey app to use this dongle.",
    })
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{EventsTransport, Transport};
    use odyssey_hub_common::firmware_version::FirmwareVersion;

    use super::*;

    #[test]
    fn addresses_are_uppercase_and_colon_separated() {
        assert_eq!(
            format_address([0, 1, 0xAB, 0xCD, 0xEF, 0xFF]),
            "00:01:AB:CD:EF:FF"
        );
    }

    fn device(gate: DeviceGate) -> Device {
        Device {
            uuid: [0; 6],
            transport: Transport::Usb,
            control: false,
            dfu: DfuMode::Bootloader,
            auto_transport: false,
            gate,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0x5211,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
        }
    }

    #[test]
    fn a_gated_device_label_names_the_gate_instead_of_dfu() {
        for (gate, mark) in [
            (DeviceGate::None, "update mode"),
            (DeviceGate::UpdateRequired, "needs firmware update"),
            (DeviceGate::DesktopUpdateRequired, "update the Odyssey app"),
            (DeviceGate::ConnectOverUsb, "plug in USB to update"),
            (DeviceGate::SchemaMismatch, "needs update"),
            (DeviceGate::Unknown, "update the Odyssey app"),
        ] {
            let label = device_label(&device(gate));
            assert!(label.contains(&format!("[{mark}]")), "{label}");
        }
    }

    #[test]
    fn unknown_dongle_state_asks_for_a_desktop_update() {
        assert_eq!(dongle_message(DongleState::Ready), None);
        assert_eq!(
            dongle_message(DongleState::Unknown),
            Some("Update the Odyssey app to use this dongle.")
        );
    }
}
