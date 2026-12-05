use odyssey_hub_common as common;
use odyssey_hub_common::device::{DeviceGate as CommonDeviceGate, DfuMode as CommonDfuMode};

use super::hardware_address::address_from_bytes;
use crate::{Device, DeviceGate, DfuMode, EventsTransport, FirmwareVersion, Transport};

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
        reason = "released SDK clients read the capability bitfield"
    )]
    fn from(d: common::device::Device) -> Self {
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
            netcore_release: if d.netcore_known {
                u32::from(d.netcore_release)
            } else {
                0
            },
            bootloader_version: (d.bootloader_version != [0, 0, 0]).then_some(FirmwareVersion {
                major: d.bootloader_version[0],
                minor: d.bootloader_version[1],
                patch: d.bootloader_version[2],
            }),
        }
    }
}

/// The `capabilities` bitfield clients before Odyssey Desktop 0.7.6 read.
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

    fn try_from(d: Device) -> Result<Self, Self::Error> {
        let firmware_version = if let Some(version) = d.firmware_version {
            [version.major, version.minor, version.patch]
        } else {
            [0; 3]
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
            netcore_release: u16::try_from(d.netcore_release)
                .map_err(|_conversion_error| "net core release exceeds u16")?,
            bootloader_version: d.bootloader_version.map_or([0; 3], |version| {
                [version.major, version.minor, version.patch]
            }),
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
    fn netcore_release_preserves_presence_and_checks_width() {
        for (known, release) in [(false, 0), (true, 0), (true, u32::from(u16::MAX))] {
            let wire = Device {
                uuid: vec![0; 6],
                netcore_known: known,
                netcore_release: release,
                capabilities: if known { 0x08 } else { 0 },
                ..Device::default()
            };
            let decoded = common::device::Device::try_from(wire.clone()).expect("valid release");
            assert_eq!(decoded.netcore_known, known, "{release}");
            assert_eq!(Device::from(decoded), wire, "{release}");
        }
        assert_eq!(
            common::device::Device::try_from(Device {
                uuid: vec![0; 6],
                netcore_known: true,
                netcore_release: u32::from(u16::MAX) + 1,
                ..Device::default()
            }),
            Err("net core release exceeds u16")
        );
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
