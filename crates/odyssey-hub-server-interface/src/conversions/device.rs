use odyssey_hub_common as common;
use odyssey_hub_common::device::{
    Availability as CommonAvailability, DeviceGate as CommonDeviceGate, DfuMode as CommonDfuMode,
};

use super::hardware_address::address_from_bytes;
use crate::{
    Availability, Device, DeviceGate, DfuMode, EventsTransport, FirmwareVersion, Transport,
};

impl From<common::device::Transport> for Transport {
    fn from(t: common::device::Transport) -> Self {
        match t {
            common::device::Transport::Usb => Self::Usb,
            common::device::Transport::UsbMux => Self::UsbMux,
            common::device::Transport::UdpMux => Self::UdpMux,
        }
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
            transport: Transport::from(d.transport) as i32,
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
            auto_transport: d.auto_transport,
            gate: match d.gate {
                CommonDeviceGate::None | CommonDeviceGate::Unknown => DeviceGate::None,
                CommonDeviceGate::UpdateRequired => DeviceGate::UpdateRequired,
                CommonDeviceGate::DesktopUpdateRequired => DeviceGate::DesktopUpdateRequired,
                CommonDeviceGate::ConnectOverUsb => DeviceGate::ConnectOverUsb,
                CommonDeviceGate::SchemaMismatch => DeviceGate::SchemaMismatch,
            } as i32,
            events_transport: match d.events_transport {
                common::device::EventsTransport::Wired => EventsTransport::Wired as i32,
                common::device::EventsTransport::Bluetooth => EventsTransport::Bluetooth as i32,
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
        (d.auto_transport, 0x10),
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
        let netcore_version = if let Some(text) = d.netcore_version.as_deref() {
            text.parse()
                .map_err(|_conversion_error| "net core version is not an Odyssey release")?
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
                .map_err(|_conversion_error| "unknown device transport")?
                .into(),
            control: d.control,
            dfu: match DfuMode::try_from(d.dfu).unwrap_or_default() {
                DfuMode::None => CommonDfuMode::None,
                DfuMode::Bootloader => CommonDfuMode::Bootloader,
                DfuMode::Application => CommonDfuMode::Application,
            },
            auto_transport: d.auto_transport,
            gate: match DeviceGate::try_from(d.gate) {
                Ok(DeviceGate::None) => CommonDeviceGate::None,
                Ok(DeviceGate::UpdateRequired) => CommonDeviceGate::UpdateRequired,
                Ok(DeviceGate::DesktopUpdateRequired) => CommonDeviceGate::DesktopUpdateRequired,
                Ok(DeviceGate::ConnectOverUsb) => CommonDeviceGate::ConnectOverUsb,
                Ok(DeviceGate::SchemaMismatch) => CommonDeviceGate::SchemaMismatch,
                Err(_unknown_gate) => CommonDeviceGate::Unknown,
            },
            firmware_version,
            events_transport: match EventsTransport::try_from(d.events_transport)
                .map_err(|_conversion_error| "unknown device events transport")?
            {
                EventsTransport::Wired => common::device::EventsTransport::Wired,
                EventsTransport::Bluetooth => common::device::EventsTransport::Bluetooth,
            },
            events_connected: d.events_connected,
            product_id: u16::try_from(d.product_id)
                .map_err(|_conversion_error| "product id exceeds u16")?,
            name: Self::name_bytes(&d.name),
            firmware_identity: d
                .firmware_version_string
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(|_conversion_error| "firmware version is not an Odyssey release")?
                .unwrap_or_default(),
            netcore_known: d.netcore_known,
            netcore_version,
            bootloader_version: d
                .bootloader_version
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(|_conversion_error| "bootloader version is not an Odyssey release")?
                .unwrap_or_default(),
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
mod tests {
    #![expect(
        deprecated,
        reason = "tests check the bitfield released SDK clients read"
    )]

    use super::*;

    #[test]
    fn unknown_wire_transports_are_errors() {
        common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            transport: i32::MAX,
            ..Device::default()
        })
        .expect_err("unknown device transport must be rejected");
        common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            events_transport: i32::MAX,
            ..Device::default()
        })
        .expect_err("unknown events transport must be rejected");
    }

    #[test]
    fn firmware_identity_crosses_the_wire_as_release_text() {
        let text = "1.2.4-nightly.20261111.t201500.gabcdef012345";
        let device = common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            firmware_version_string: Some(text.to_owned()),
            ..Device::default()
        })
        .expect("a release version converts");
        assert_eq!(
            Device::from(device).firmware_version_string.as_deref(),
            Some(text)
        );
        common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            firmware_version_string: Some("1.2.3-rc.1".to_owned()),
            ..Device::default()
        })
        .expect_err("other version text must be rejected");
    }

    #[test]
    fn unknown_gate_preserves_device_fields() {
        let wire = Device {
            uuid: vec![1, 2, 3, 4, 5, 6],
            name: "tracker".to_owned(),
            control: true,
            firmware_version_string: Some("1.2.3".to_owned()),
            ..Device::default()
        };
        let mut expected = common::device::Device::try_from(wire.clone()).expect("valid device");
        expected.gate = CommonDeviceGate::Unknown;
        let decoded = common::device::Device::try_from(Device {
            gate: i32::MAX,
            ..wire
        })
        .expect("unknown gate does not invalidate device");
        assert_eq!(decoded, expected);
    }

    #[test]
    fn hub_gates_round_trip() {
        for (gate, wire_gate) in [
            (CommonDeviceGate::None, DeviceGate::None),
            (CommonDeviceGate::UpdateRequired, DeviceGate::UpdateRequired),
            (
                CommonDeviceGate::DesktopUpdateRequired,
                DeviceGate::DesktopUpdateRequired,
            ),
            (CommonDeviceGate::ConnectOverUsb, DeviceGate::ConnectOverUsb),
            (CommonDeviceGate::SchemaMismatch, DeviceGate::SchemaMismatch),
        ] {
            let wire = Device {
                uuid: vec![0; 6],
                gate: wire_gate as i32,
                ..Device::default()
            };
            let decoded = common::device::Device::try_from(wire.clone()).expect("valid device");
            assert_eq!(decoded.gate, gate, "{wire_gate:?}");
            assert_eq!(Device::from(decoded), wire, "{gate:?}");
        }
    }

    #[test]
    fn dfu_modes_round_trip_and_unknown_does_not_offer_flashing() {
        for (wire_mode, mode) in [
            (DfuMode::None as i32, CommonDfuMode::None),
            (DfuMode::Bootloader as i32, CommonDfuMode::Bootloader),
            (DfuMode::Application as i32, CommonDfuMode::Application),
            (i32::MAX, CommonDfuMode::None),
        ] {
            let device = common::device::Device::try_from(Device {
                uuid: vec![0; 6],
                dfu: wire_mode,
                ..Device::default()
            })
            .expect("valid device");
            assert_eq!(device.dfu, mode, "{wire_mode}");
            assert_eq!(
                Device::from(device).dfu,
                DfuMode::try_from(wire_mode).unwrap_or_default() as i32,
                "{wire_mode}"
            );
        }
    }

    #[test]
    fn netcore_version_round_trips_with_the_legacy_counter_beside_it() {
        for (known, version, release) in [
            (false, None, 0),
            (true, None, 0),
            (true, Some("0.0.3"), 3),
            (true, Some("0.1.0"), 0),
            (true, Some("0.1.1-dev+gabcdef012345.dirty"), 0),
            (
                true,
                Some("0.0.7-nightly.20261111.t201500.gabcdef012345"),
                0,
            ),
        ] {
            let wire = Device {
                uuid: vec![0; 6],
                netcore_known: known,
                netcore_version: version.map(str::to_owned),
                netcore_release: release,
                capabilities: if known { 0x08 } else { 0 },
                ..Device::default()
            };
            let decoded = common::device::Device::try_from(wire.clone()).expect("valid version");
            assert_eq!(decoded.netcore_known, known, "{version:?}");
            assert_eq!(Device::from(decoded), wire, "{version:?}");
        }
    }

    #[test]
    fn a_hub_that_only_sends_the_counter_reports_net_core_zero_zero_n() {
        let decode = |release| {
            common::device::Device::try_from(Device {
                uuid: vec![0; 6],
                netcore_known: true,
                netcore_release: release,
                ..Device::default()
            })
        };
        assert_eq!(
            decode(3).expect("valid counter").netcore_version,
            "0.0.3".parse().unwrap()
        );
        assert_eq!(
            decode(0).expect("valid counter").netcore_version,
            common::firmware_version::FirmwareVersion::default()
        );
        assert_eq!(
            decode(u32::from(u16::MAX) + 1),
            Err("net core release exceeds u16")
        );
    }

    #[test]
    fn unreadable_component_versions_are_refused() {
        for (netcore, bootloader) in [(Some("0.1"), None), (None, Some("one"))] {
            assert!(
                common::device::Device::try_from(Device {
                    uuid: vec![0; 6],
                    netcore_version: netcore.map(str::to_owned),
                    bootloader_version: bootloader.map(str::to_owned),
                    ..Device::default()
                })
                .is_err(),
                "{netcore:?} {bootloader:?}"
            );
        }
    }

    #[test]
    fn bootloader_version_round_trips_as_text() {
        let wire = Device {
            uuid: vec![0; 6],
            bootloader_version: Some("0.2.1-dev+gabcdef012345".into()),
            ..Device::default()
        };
        let decoded = common::device::Device::try_from(wire.clone()).expect("valid version");
        assert_eq!(decoded.bootloader_version.core, [0, 2, 1]);
        assert_eq!(Device::from(decoded), wire);
    }

    #[test]
    fn an_unknown_availability_does_not_hide_other_features() {
        let wire = Device {
            uuid: vec![0; 6],
            tracking: Availability::Available as i32,
            battery: Availability::Unavailable as i32,
            rename: 99,
            ..Device::default()
        };
        let device = common::device::Device::try_from(wire).unwrap();
        assert_eq!(device.availability.rename, CommonAvailability::Unknown);
        assert_eq!(device.availability.alignment, CommonAvailability::Unknown);
        let decoded = Device::from(device);
        assert_eq!(decoded.tracking(), Availability::Available);
        assert_eq!(decoded.battery(), Availability::Unavailable);
    }

    #[test]
    fn released_clients_read_the_capability_bits() {
        let device = common::device::Device {
            control: true,
            events_connected: true,
            dfu: CommonDfuMode::Application,
            netcore_known: true,
            auto_transport: true,
            ..common::device::Device::try_from(Device {
                uuid: vec![0; 6],
                ..Device::default()
            })
            .expect("valid device")
        };
        assert_eq!(Device::from(device).capabilities, 0x1F);
    }
}
