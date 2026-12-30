//! How the app names a device or a Bluetooth address, and what it says about a device that needs
//! something.

use std::collections::HashMap;

use gpui::ElementId;
use odyssey_hub_client::client::{BondedTracker, DongleInfo, DongleState};
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, Transport};
use odyssey_protocol::control::ble_address;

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

/// Whether `address` is the Bluetooth address of `device`.
pub(crate) fn has_address(device: &Device, address: [u8; 6]) -> bool {
    device.uuid == address || ble_address(device.uuid) == address
}

/// The trackers of every dongle that was ready since the app started, by the dongle's id.
///
/// A dongle that restarts for an update isn't listed meanwhile, and keeps its name this way.
#[derive(Debug, Default)]
pub(crate) struct DongleTrackers(HashMap<String, Vec<BondedTracker>>);

impl DongleTrackers {
    pub(crate) fn note(&mut self, dongles: &[DongleInfo]) {
        for dongle in dongles {
            if dongle.state == DongleState::Ready {
                self.0.insert(
                    dongle.id.to_ascii_lowercase(),
                    dongle.bonded_trackers.clone(),
                );
            }
        }
    }

    fn of(&self, id: &str) -> &[BondedTracker] {
        self.0
            .get(&id.to_ascii_lowercase())
            .map_or(&[], Vec::as_slice)
    }
}

/// What a tracker that a dongle is paired with is called, also while it is turned off. `None` if
/// it isn't connected and nobody named it.
pub(crate) fn bonded_tracker_name(tracker: &BondedTracker, devices: &[Device]) -> Option<String> {
    devices
        .iter()
        .find(|device| has_address(device, tracker.address))
        .map(|device| device_name_in(device, devices))
        .or_else(|| (!tracker.name.is_empty()).then(|| tracker.name.clone()))
}

/// What a dongle is called: after its tracker, so nobody has to name both. Without a tracker that
/// has a name, it goes by its product. The end of its serial number tells it apart from another of
/// the `listed` ids that would be called the same.
pub(crate) fn dongle_name<'a>(
    id: &str,
    listed: impl IntoIterator<Item = &'a str>,
    trackers: &DongleTrackers,
    devices: &[Device],
) -> String {
    let base = dongle_base(id, trackers, devices);
    let mut same = listed
        .into_iter()
        .filter(|other| {
            !other.eq_ignore_ascii_case(id) && dongle_base(other, trackers, devices) == base
        })
        .peekable();
    if same.peek().is_none() {
        base
    } else if same.any(|other| id_end(other) == id_end(id)) {
        format!("{base} ({id})")
    } else {
        format!("{base} · {}", id_end(id))
    }
}

fn dongle_base(id: &str, trackers: &DongleTrackers, devices: &[Device]) -> String {
    let named: Vec<String> = trackers
        .of(id)
        .iter()
        .filter(|tracker| {
            // A tracker without a name would only lend the dongle its own number, and only while
            // it is connected.
            let listed = devices
                .iter()
                .find(|device| has_address(device, tracker.address));
            !listed
                .map_or(tracker.name.as_str(), Device::name)
                .is_empty()
        })
        .filter_map(|tracker| bonded_tracker_name(tracker, devices))
        .collect();
    if named.is_empty() {
        "Odyssey Dongle".into()
    } else {
        let named: Vec<&str> = named.iter().map(String::as_str).collect();
        format!("Dongle for {}", name_some(&named))
    }
}

/// The last four characters of a dongle's id.
fn id_end(id: &str) -> String {
    let start = id.char_indices().rev().nth(3).map_or(0, |(start, _)| start);
    id[start..].to_uppercase()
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
        DeviceGate::DongleUpdateRequired => Some("update its dongle"),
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
        DeviceGate::DongleUpdateRequired => {
            "The dongle that this tracker uses has firmware that is too old for this version of the Odyssey app. Update the dongle on the Devices page."
        }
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
    fn a_dongle_is_called_after_its_tracker_and_tells_itself_apart_only_if_it_has_to() {
        let named = |last: u8, name: &str| {
            let mut device = device(DeviceGate::None);
            device.uuid = [1, 2, 3, 4, 5, last];
            device.name = Device::name_bytes(name);
            device
        };
        let paired = |id: &str, last: u8, name: &str| DongleInfo {
            id: id.into(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: FirmwareVersion::default(),
            connected_devices: Vec::new(),
            bonded_trackers: vec![BondedTracker {
                address: ble_address([1, 2, 3, 4, 5, last]),
                name: name.into(),
            }],
            state: DongleState::Ready,
        };
        let unpaired = |id: &str| DongleInfo {
            bonded_trackers: Vec::new(),
            ..paired(id, 0, "")
        };
        let names = |dongles: &[DongleInfo], devices: &[Device]| -> Vec<String> {
            let mut trackers = DongleTrackers::default();
            trackers.note(dongles);
            let ids = || dongles.iter().map(|dongle| dongle.id.as_str());
            ids()
                .map(|id| dongle_name(id, ids(), &trackers, devices))
                .collect()
        };

        assert_eq!(names(&[unpaired("9f03ab12")], &[]), ["Odyssey Dongle"]);
        assert_eq!(
            names(
                &[
                    unpaired("9f03ab12"),
                    unpaired("9f03cd34"),
                    paired("9f03ef56", 1, "Rifle"),
                ],
                &[],
            ),
            [
                "Odyssey Dongle · AB12",
                "Odyssey Dongle · CD34",
                "Dongle for Rifle"
            ]
        );
        // The list of trackers has the latest name. One that has none lends none.
        assert_eq!(
            names(&[paired("a1", 1, "Rifle")], &[named(1, "Left gun")]),
            ["Dongle for Left gun"]
        );
        assert_eq!(
            names(&[paired("a1", 1, "")], &[named(1, "")]),
            ["Odyssey Dongle"]
        );
        // One tracker can be paired with two dongles.
        assert_eq!(
            names(&[paired("a1", 1, "Rifle"), paired("b1", 1, "Rifle")], &[]),
            ["Dongle for Rifle · A1", "Dongle for Rifle · B1"]
        );
        assert_eq!(
            names(&[unpaired("1ab12"), unpaired("2ab12")], &[]),
            ["Odyssey Dongle (1ab12)", "Odyssey Dongle (2ab12)"]
        );
    }

    #[test]
    fn a_dongle_keeps_its_name_while_it_restarts_for_an_update() {
        let ready = DongleInfo {
            id: "9f03ab12".into(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: FirmwareVersion::default(),
            connected_devices: Vec::new(),
            bonded_trackers: vec![BondedTracker {
                address: [1; 6],
                name: "Rifle".into(),
            }],
            state: DongleState::Ready,
        };
        let mut trackers = DongleTrackers::default();
        trackers.note(std::slice::from_ref(&ready));
        trackers.note(&[]);
        trackers.note(&[DongleInfo {
            bonded_trackers: Vec::new(),
            state: DongleState::UpdateRequired,
            ..ready.clone()
        }]);
        // The updater reads the id from USB, where its case can differ.
        let name = |trackers: &_| dongle_name("9F03AB12", [], trackers, &[]);
        assert_eq!(name(&trackers), "Dongle for Rifle");
        trackers.note(&[DongleInfo {
            bonded_trackers: Vec::new(),
            ..ready
        }]);
        assert_eq!(name(&trackers), "Odyssey Dongle");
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
