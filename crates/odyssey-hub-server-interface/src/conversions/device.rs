use odyssey_hub_common as common;
use odyssey_hub_common::device::{
    Availability as CommonAvailability, DeviceGate as CommonDeviceGate, DfuMode as CommonDfuMode,
};

use super::UNRECOGNIZED;
use super::hardware_address::address_from_bytes;
use crate::{
    Availability, Device, DeviceGate, DfuMode, EventsTransport, FirmwareVersion, Transport,
};

fn transport_to_wire(transport: common::device::Transport) -> i32 {
    match transport {
        common::device::Transport::Usb => Transport::Usb as i32,
        common::device::Transport::UsbMux => Transport::UsbMux as i32,
        common::device::Transport::UdpMux => Transport::UdpMux as i32,
        common::device::Transport::Unknown => UNRECOGNIZED,
    }
}
impl From<Transport> for common::device::Transport {
    fn from(t: Transport) -> Self {
        match t {
            Transport::Usb => Self::Usb,
            Transport::UsbMux => Self::UsbMux,
            Transport::UdpMux => Self::UdpMux,
        }
    }
}

impl From<common::device::Device> for Device {
    #[expect(
        deprecated,
        reason = "released SDK clients read the capability bitfield and the net core counter"
    )]
    fn from(d: common::device::Device) -> Self {
        let availability = d.availability;
        Self {
            uuid: d.uuid.to_vec(),
            transport: transport_to_wire(d.transport),
            name: d.name().to_owned(),
            firmware_version: if d.firmware_version == [0, 0, 0] {
                None
            } else {
                Some(FirmwareVersion {
                    major: d.firmware_version[0],
                    minor: d.firmware_version[1],
                    patch: d.firmware_version[2],
                })
            },
            control: d.control,
            dfu: match d.dfu {
                CommonDfuMode::None => DfuMode::None,
                CommonDfuMode::Bootloader => DfuMode::Bootloader,
                CommonDfuMode::Application => DfuMode::Application,
            } as i32,
            gate: match d.gate {
                CommonDeviceGate::None | CommonDeviceGate::Unknown => DeviceGate::None,
                CommonDeviceGate::UpdateRequired => DeviceGate::UpdateRequired,
                CommonDeviceGate::DesktopUpdateRequired => DeviceGate::DesktopUpdateRequired,
                CommonDeviceGate::ConnectOverUsb => DeviceGate::ConnectOverUsb,
                CommonDeviceGate::SchemaMismatch => DeviceGate::SchemaMismatch,
                CommonDeviceGate::NoUsbPermission => DeviceGate::NoUsbPermission,
                CommonDeviceGate::UsbInUse => DeviceGate::UsbInUse,
                CommonDeviceGate::DongleUpdateRequired => DeviceGate::DongleUpdateRequired,
            } as i32,
            events_transport: match d.events_transport {
                common::device::EventsTransport::Wired => EventsTransport::Wired as i32,
                common::device::EventsTransport::Bluetooth => EventsTransport::Bluetooth as i32,
                common::device::EventsTransport::Unknown => UNRECOGNIZED,
            },
            events_connected: d.events_connected,
            product_id: u32::from(d.product_id),
            firmware_version_string: d
                .firmware_identity
                .known()
                .map(|version| version.to_string()),
            capabilities: legacy_capabilities(&d),
            netcore_known: d.netcore_known,
            netcore_release: legacy_netcore_counter(d.netcore_version),
            netcore_version: d.netcore_version.known().map(|version| version.to_string()),
            bootloader_version: d
                .bootloader_version
                .known()
                .map(|version| version.to_string()),
            tracking: availability_to_wire(availability.tracking) as i32,
            alignment: availability_to_wire(availability.alignment) as i32,
            rename: availability_to_wire(availability.rename) as i32,
            camera_settings: availability_to_wire(availability.camera_settings) as i32,
            battery: availability_to_wire(availability.battery) as i32,
            firmware_update: availability_to_wire(availability.firmware_update) as i32,
        }
    }
}

fn availability_to_wire(value: CommonAvailability) -> Availability {
    match value {
        CommonAvailability::Unknown => Availability::Unknown,
        CommonAvailability::Available => Availability::Available,
        CommonAvailability::Unavailable => Availability::Unavailable,
    }
}

fn availability_from_wire(value: Availability) -> CommonAvailability {
    match value {
        Availability::Unknown => CommonAvailability::Unknown,
        Availability::Available => CommonAvailability::Available,
        Availability::Unavailable => CommonAvailability::Unavailable,
    }
}

/// Reads a version string. Text this client cannot read, such as a release channel added later,
/// is an unknown version.
pub fn version_from_wire(text: Option<&str>) -> common::firmware_version::FirmwareVersion {
    text.and_then(|text| text.parse().ok()).unwrap_or_default()
}

/// Returns the net-core release counter that released clients read: the `N` of a Stable
/// `0.0.N`, else 0.
fn legacy_netcore_counter(version: common::firmware_version::FirmwareVersion) -> u32 {
    match version {
        common::firmware_version::FirmwareVersion {
            core: [0, 0, counter],
            channel: common::firmware_version::FirmwareChannel::Stable,
            ..
        } if u16::try_from(counter).is_ok() => counter,
        _ => 0,
    }
}

/// Returns the `capabilities` bitfield that clients before Odyssey Desktop 0.7.6 read.
fn legacy_capabilities(d: &common::device::Device) -> u32 {
    [
        (d.control, 0x01),
        (d.events_connected, 0x02),
        (d.dfu != CommonDfuMode::None, 0x04),
        (d.netcore_known, 0x08),
        // The device picks between USB and Bluetooth on its own.
        (true, 0x10),
    ]
    .into_iter()
    .filter_map(|(set, bit)| set.then_some(bit))
    .sum()
}
impl TryFrom<Device> for common::device::Device {
    type Error = &'static str;

    #[expect(
        deprecated,
        reason = "a hub older than `netcore_version` reports only the net core counter"
    )]
    fn try_from(d: Device) -> Result<Self, Self::Error> {
        let firmware_version = if let Some(version) = d.firmware_version {
            [version.major, version.minor, version.patch]
        } else {
            [0; 3]
        };
        let counter = u16::try_from(d.netcore_release)
            .map_err(|_conversion_error| "net core release exceeds u16")?;
        let netcore_version = if d.netcore_version.is_some() {
            version_from_wire(d.netcore_version.as_deref())
        } else if counter == 0 {
            common::firmware_version::FirmwareVersion::default()
        } else {
            format!("0.0.{counter}")
                .parse()
                .map_err(|_conversion_error| "net core release is not a version")?
        };
        Ok(Self {
            uuid: address_from_bytes(&d.uuid)?,
            transport: Transport::try_from(d.transport)
                .map_or(common::device::Transport::Unknown, Into::into),
            control: d.control,
            dfu: match DfuMode::try_from(d.dfu).unwrap_or_default() {
                DfuMode::None => CommonDfuMode::None,
                DfuMode::Bootloader => CommonDfuMode::Bootloader,
                DfuMode::Application => CommonDfuMode::Application,
            },
            gate: match DeviceGate::try_from(d.gate) {
                Ok(DeviceGate::None) => CommonDeviceGate::None,
                Ok(DeviceGate::UpdateRequired) => CommonDeviceGate::UpdateRequired,
                Ok(DeviceGate::DesktopUpdateRequired) => CommonDeviceGate::DesktopUpdateRequired,
                Ok(DeviceGate::ConnectOverUsb) => CommonDeviceGate::ConnectOverUsb,
                Ok(DeviceGate::SchemaMismatch) => CommonDeviceGate::SchemaMismatch,
                Ok(DeviceGate::NoUsbPermission) => CommonDeviceGate::NoUsbPermission,
                Ok(DeviceGate::UsbInUse) => CommonDeviceGate::UsbInUse,
                Ok(DeviceGate::DongleUpdateRequired) => CommonDeviceGate::DongleUpdateRequired,
                Err(_unknown_gate) => CommonDeviceGate::Unknown,
            },
            firmware_version,
            events_transport: match EventsTransport::try_from(d.events_transport) {
                Ok(EventsTransport::Wired) => common::device::EventsTransport::Wired,
                Ok(EventsTransport::Bluetooth) => common::device::EventsTransport::Bluetooth,
                Err(_unknown_transport) => common::device::EventsTransport::Unknown,
            },
            events_connected: d.events_connected,
            product_id: u16::try_from(d.product_id)
                .map_err(|_conversion_error| "product id exceeds u16")?,
            name: Self::name_bytes(&d.name),
            firmware_identity: version_from_wire(d.firmware_version_string.as_deref()),
            netcore_known: d.netcore_known,
            netcore_version,
            bootloader_version: version_from_wire(d.bootloader_version.as_deref()),
            availability: common::device::DeviceAvailability {
                tracking: Availability::try_from(d.tracking)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
                alignment: Availability::try_from(d.alignment)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
                rename: Availability::try_from(d.rename)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
                camera_settings: Availability::try_from(d.camera_settings)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
                battery: Availability::try_from(d.battery)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
                firmware_update: Availability::try_from(d.firmware_update)
                    .map_or(CommonAvailability::Unknown, availability_from_wire),
            },
        })
    }
}

#[cfg(test)]
mod tests;
