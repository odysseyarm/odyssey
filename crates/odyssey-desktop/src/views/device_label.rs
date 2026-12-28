//! How the app names a device or a Bluetooth address, and what it says about a device that needs
//! something.

use gpui::ElementId;
use odyssey_hub_client::client::DongleState;
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, Transport};

use crate::components::ui::{Button, ButtonKind, button};
use crate::theme::Palette;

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

/// Whether a device has Bluetooth to pair. A tracker that is always wired and a marker board on
/// USB don't pair from here.
pub(crate) fn can_pair(device: &Device) -> bool {
    matches!(
        device.product_id,
        PRODUCT_ID_ATS_LITE | PRODUCT_ID_ATS_LITE1
    )
}

/// How this computer reaches a device.
pub(crate) fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::Usb => "USB",
        Transport::UsbMux => "Bluetooth",
        Transport::UdpMux => "Network",
        Transport::Unknown => "Unknown",
    }
}

/// An address as colon-separated uppercase hex bytes.
pub(crate) fn format_address(address: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        address[0], address[1], address[2], address[3], address[4], address[5]
    )
}

/// Device's assigned name or product plus stable address when needed.
pub(crate) fn device_label_in(device: &Device, devices: &[Device]) -> String {
    state_mark(device, device_name_in(device, devices))
}

/// [`device_label_in`] without the mark that says what is wrong with the device.
pub(crate) fn device_name_in(device: &Device, devices: &[Device]) -> String {
    let base = label_base(device);
    let mut needs_suffix = device.name().is_empty();
    for other in devices {
        if other.uuid != device.uuid && label_base(other) == base {
            if other.uuid[4..] == device.uuid[4..] {
                return format!("{base} ({})", format_address(device.uuid));
            }
            needs_suffix = true;
        }
    }
    if needs_suffix {
        format!("{base} · {:02X}{:02X}", device.uuid[4], device.uuid[5])
    } else {
        base.to_owned()
    }
}

/// Whether every word of `search` is somewhere in `parts`.
pub(crate) fn matches_search(search: &str, parts: &[&str]) -> bool {
    let text = parts.join("\n").to_lowercase();
    search
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

/// More trackers than this get a search and a list that scrolls in its own space.
pub(crate) const FEW_TRACKERS: usize = 5;

/// The trackers besides `chosen` that match `search`, with their labels. They are in order of name,
/// so a tracker keeps its place when it reconnects.
pub(crate) fn other_trackers<'a>(
    devices: &'a [Device],
    chosen: Option<[u8; 6]>,
    search: &str,
) -> Vec<(String, &'a Device)> {
    let mut others: Vec<(String, &Device)> = devices
        .iter()
        .filter(|device| chosen != Some(device.uuid))
        .map(|device| (device_label_in(device, devices), device))
        .filter(|(label, device)| {
            matches_search(
                search,
                &[
                    label,
                    &format_address(device.uuid),
                    transport_name(device.transport),
                ],
            )
        })
        .collect();
    others.sort_by_cached_key(|(label, _)| label.to_lowercase());
    others
}

/// Names a few trackers and counts the rest: `A, B and 10 more`.
pub(crate) fn name_some(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first, second] => format!("{first} and {second}"),
        [first, second, rest @ ..] => format!("{first}, {second} and {} more", rest.len()),
    }
}

fn label_base(device: &Device) -> &str {
    match device.name() {
        "" => device_type(device),
        name => name,
    }
}

fn state_mark(device: &Device, label: String) -> String {
    if let Some(mark) = gate_mark(device.gate) {
        format!("{label} [{mark}]")
    } else if device.dfu != DfuMode::None && !device.control {
        format!("{label} [update mode]")
    } else {
        label
    }
}

fn gate_mark(gate: DeviceGate) -> Option<&'static str> {
    match gate {
        DeviceGate::None => None,
        DeviceGate::UpdateRequired => Some("needs firmware update"),
        DeviceGate::DesktopUpdateRequired | DeviceGate::Unknown => Some("update the Odyssey app"),
        DeviceGate::ConnectOverUsb => Some("plug in USB to update"),
        DeviceGate::SchemaMismatch => Some("needs update"),
        DeviceGate::NoUsbPermission => Some("needs USB permission"),
        DeviceGate::UsbInUse => Some("used by another program"),
    }
}

/// For a device or dongle that the user may not open.
pub(crate) const NO_USB_PERMISSION: &str = "Linux doesn't let the Odyssey app open this device. Install the USB rules from the Linux install guide, then unplug the device and plug it back in.";
/// For a device or dongle that another program has open.
pub(crate) const USB_IN_USE: &str =
    "Another program is using this device. Close that program, and the device connects by itself.";

/// Opens the guide that [`NO_USB_PERMISSION`] sends people to.
pub(crate) fn linux_guide_button(id: impl Into<ElementId>, p: &Palette) -> Button {
    const GUIDE: &str =
        "https://github.com/odysseyarm/odyssey/blob/master/docs/install/linux.md#usb-access";
    button(id, "Open install guide", ButtonKind::Secondary, p)
        .small()
        .on_click(|_, _, cx| cx.open_url(GUIDE))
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
        DeviceGate::NoUsbPermission => NO_USB_PERMISSION,
        DeviceGate::UsbInUse => USB_IN_USE,
    })
}

pub(crate) fn dongle_message(state: DongleState) -> Option<&'static str> {
    Some(match state {
        DongleState::Ready => return None,
        DongleState::UpdateRequired => {
            "This dongle's firmware is too old for this version of the Odyssey app. Update it on the Devices page."
        }
        DongleState::DesktopUpdateRequired => {
            "This dongle's firmware is newer than this version of the Odyssey app. Update the Odyssey app to use it."
        }
        DongleState::Unknown => "Update the Odyssey app to use this dongle.",
        DongleState::NoUsbPermission => NO_USB_PERMISSION,
        DongleState::UsbInUse => USB_IN_USE,
    })
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{DeviceAvailability, EventsTransport};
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
            availability: DeviceAvailability::default(),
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
    fn the_other_trackers_are_in_order_of_name_and_match_the_search() {
        let named = |last: u8, name: &str| {
            let mut device = device(DeviceGate::None);
            device.control = true;
            device.dfu = DfuMode::None;
            device.uuid[5] = last;
            device.name = Device::name_bytes(name);
            device
        };
        let devices = [named(3, "right"), named(1, "Left"), named(2, "Middle")];
        let names = |chosen, search| -> Vec<String> {
            other_trackers(&devices, chosen, search)
                .into_iter()
                .map(|(label, _)| label)
                .collect()
        };
        assert_eq!(names(Some(devices[2].uuid), ""), ["Left", "right"]);
        assert_eq!(names(None, "le"), ["Left", "Middle"]);
        assert_eq!(names(None, "00:03"), ["right"]);
        assert_eq!(names(Some(devices[1].uuid), "left"), [""; 0]);
    }

    #[test]
    fn assigned_label_omits_address_when_name_is_unique() {
        let mut device = device(DeviceGate::None);
        device.control = true;
        device.dfu = DfuMode::None;
        device.name = Device::name_bytes("Left marker");
        device.uuid = [0, 1, 2, 3, 0xab, 0xcd];
        assert_eq!(
            device_label_in(&device, std::slice::from_ref(&device)),
            "Left marker"
        );
    }

    #[test]
    fn duplicate_names_get_short_addresses() {
        let mut first = device(DeviceGate::None);
        first.control = true;
        first.dfu = DfuMode::None;
        first.name = Device::name_bytes("Marker");
        first.uuid = [0, 1, 2, 3, 0xab, 0xcd];
        let mut second = first.clone();
        second.uuid = [1, 1, 2, 3, 0xab, 0xef];
        assert_eq!(
            [
                device_label_in(&first, &[first.clone(), second.clone()]),
                device_label_in(&second, &[first.clone(), second.clone()])
            ],
            ["Marker · ABCD", "Marker · ABEF"]
        );
        first.name = Device::name_bytes("");
        second.name = Device::name_bytes("");
        assert_eq!(
            device_label_in(&first, &[first.clone(), second]),
            "ATS Lite1 · ABCD"
        );
    }

    #[test]
    fn duplicate_names_with_same_short_address_get_full_addresses() {
        let mut first = device(DeviceGate::None);
        first.control = true;
        first.dfu = DfuMode::None;
        first.name = Device::name_bytes("Marker");
        first.uuid = [0, 1, 2, 3, 0xab, 0xcd];
        let mut second = first.clone();
        second.uuid = [1, 1, 2, 3, 0xab, 0xcd];
        assert_eq!(
            [
                device_label_in(&first, &[first.clone(), second.clone()]),
                device_label_in(&second, &[first.clone(), second.clone()]),
            ],
            ["Marker (00:01:02:03:AB:CD)", "Marker (01:01:02:03:AB:CD)"]
        );
    }

    #[test]
    fn a_message_names_two_trackers_at_most() {
        assert_eq!(name_some(&["A"]), "A");
        assert_eq!(name_some(&["A", "B"]), "A and B");
        assert_eq!(name_some(&["A", "B", "C"]), "A, B and 1 more");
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
