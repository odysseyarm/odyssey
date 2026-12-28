//! What the hub makes of a connection attempt: a unit to serve, or one it can only list.

use odyssey_hub_common::device::{
    Device, DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ProductId;
use odyssey_protocol::v1::{Hello, ReportKind};
use odyssey_usb::device::{Session, VmDevice, schema_mismatch};
use odyssey_usb::{Error, Result};
use tracing::{info, warn};

use super::transport_selection::TransportSelection;

/// Why the hub lists a unit it reached without giving it a handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unserved {
    /// The firmware only speaks older wire protocols. Only USB DFU reaches it.
    UpdateRequired,
    /// The unit's minimum wire-protocol version exceeds the maximum this Desktop build supports.
    DesktopUpdateRequired,
    /// A unit behind Bluetooth or a dongle that does not answer `Hello`.
    ConnectOverUsb,
}

impl Unserved {
    /// The device-list state that tells clients what to offer.
    pub(super) const fn gate(self) -> DeviceGate {
        match self {
            Self::UpdateRequired => DeviceGate::UpdateRequired,
            Self::DesktopUpdateRequired => DeviceGate::DesktopUpdateRequired,
            Self::ConnectOverUsb => DeviceGate::ConnectOverUsb,
        }
    }
}

/// The device-list entry of a unit behind Bluetooth that answered but is not served. Without a
/// `Hello` its BLE address stands in for its uuid, and nothing else about it is known.
pub(super) fn unserved_radio_device(
    address: [u8; 6],
    name: [u8; 33],
    unserved: Unserved,
) -> Device {
    Device {
        uuid: address,
        transport: Transport::UsbMux,
        control: false,
        dfu: DfuMode::None,
        auto_transport: false,
        gate: unserved.gate(),
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0, 0, 0],
        events_transport: EventsTransport::Bluetooth,
        events_connected: false,
        product_id: 0,
        name,
        netcore_known: false,
        netcore_version: FirmwareVersion::default(),
        bootloader_version: FirmwareVersion::default(),
        availability: DeviceAvailability::default(),
    }
}

/// The device-list entry of a unit behind Bluetooth that a handler serves, before it gets a link:
/// it has no control and no events yet. `update_only` units speak an older protocol.
pub(super) fn radio_device(
    hello: &Hello,
    update_only: bool,
    name: [u8; 33],
    availability: DeviceAvailability,
) -> Device {
    let netcore_version = FirmwareVersion::from(hello.netcore_version);
    Device {
        uuid: hello.serial,
        // No value names the computer's own adapter: OTA and the device list go by `UsbMux` for
        // every unit that only Bluetooth reaches.
        transport: Transport::UsbMux,
        control: false,
        dfu: DfuMode::None,
        auto_transport: TransportSelection::for_hello(hello) == TransportSelection::Automatic,
        gate: if update_only {
            DeviceGate::UpdateRequired
        } else {
            schema_gate(hello.serial, hello)
        },
        firmware_identity: firmware_identity(hello).unwrap_or_default(),
        firmware_version: hello.firmware_version.core(),
        events_transport: EventsTransport::Bluetooth,
        events_connected: false,
        product_id: hello.product_id,
        name,
        netcore_known: netcore_version.known().is_some(),
        netcore_version,
        bootloader_version: hello.bootloader_version.into(),
        availability,
    }
}

/// Whether a new Bluetooth link to a unit still has the streams of a previous session, which have
/// to be stopped before anything else is read. Old firmware does.
///
/// Firmware that picks its own transport ends them with the session. Its first versions shared one
/// set between USB and Bluetooth, though, so a reset would cut off the reports that a plugged-in
/// unit is sending over USB.
pub(super) fn keeps_streams_per_link(hello: &Hello) -> bool {
    TransportSelection::for_hello(hello) == TransportSelection::Manual
}

/// A unit that answered, or the reason it will not be served.
pub(super) enum Connection {
    Ready { device: VmDevice, hello: Box<Hello> },
    Unserved(Unserved, Option<Box<Hello>>),
}

/// Sorts a connection attempt. Only errors that are not a gate outcome stay errors.
pub(super) fn classify(attempt: Result<Session>) -> Result<Connection> {
    match attempt {
        Ok(Session::Ready { device, hello } | Session::UpdateOnly { device, hello }) => {
            Ok(Connection::Ready { device, hello })
        }
        Ok(Session::DfuOnly { hello }) => {
            Ok(Connection::Unserved(Unserved::UpdateRequired, Some(hello)))
        }
        Ok(Session::UpdateRequired) => Ok(Connection::Unserved(Unserved::UpdateRequired, None)),
        Ok(Session::DesktopUpdateRequired) => {
            info!("A unit requires a newer Odyssey Desktop");
            Ok(Connection::Unserved(Unserved::DesktopUpdateRequired, None))
        }
        Err(Error::ConnectOverUsb) => Ok(Connection::Unserved(Unserved::ConnectOverUsb, None)),
        Err(error) => Err(error),
    }
}

/// A partial match keeps the link usable. The reader skips incompatible reports.
pub(super) fn streams_refused(hello: &Hello) -> bool {
    schema_mismatch(hello).is_some()
        && !ReportKind::ALL
            .into_iter()
            .any(|kind| hello.supports_report(kind))
}

/// Whether every marker report the unit's firmware sends decodes here.
pub(super) fn markers_supported(hello: &Hello) -> bool {
    // Lite1 picks dense or sparse per frame; legacy firmware sends combined frames.
    let kinds: &[ReportKind] = match ProductId::from_u16(hello.product_id) {
        Some(ProductId::AtsPro) => &[ReportKind::Markers, ReportKind::SparseMarkers],
        Some(ProductId::AtsVm | ProductId::AtsLite) => &[ReportKind::LegacyMarkers],
        Some(ProductId::Mux | ProductId::MarkerBoard) | None => &[
            ReportKind::Markers,
            ReportKind::SparseMarkers,
            ReportKind::LegacyMarkers,
        ],
    };
    kinds.iter().all(|&kind| hello.supports_report(kind))
}

/// The device-list gate for a unit that answered `Hello`.
pub(super) fn gate(hello: &Hello) -> DeviceGate {
    if markers_supported(hello) {
        DeviceGate::None
    } else {
        DeviceGate::SchemaMismatch
    }
}

/// [`gate`] for a unit being listed, logging a mismatch once.
pub(super) fn schema_gate(uuid: [u8; 6], hello: &Hello) -> DeviceGate {
    let gate = gate(hello);
    if gate == DeviceGate::SchemaMismatch {
        warn!("Device {uuid:02x?} sends marker reports this Desktop cannot read");
    }
    gate
}

/// The unit's full firmware identity from its `Hello`. Unknown identities stay unknown.
pub(super) fn firmware_identity(hello: &Hello) -> Option<FirmwareVersion> {
    hello.firmware_version.known().map(Into::into)
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::{Capabilities, DeviceKind};

    use super::*;

    fn hello(firmware: &str, hash: [u8; 8]) -> Hello {
        let firmware_version: odyssey_protocol::FirmwareVersion = if firmware.is_empty() {
            odyssey_protocol::FirmwareVersion::Unknown
        } else {
            firmware.parse().expect("valid test firmware identity")
        };
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            0x5211,
            [1; 6],
            firmware_version,
            Capabilities::default(),
            512,
        );
        hello.data_schema_hash = hash;
        hello
    }

    #[test]
    fn matching_schema_is_compatible() {
        let same = hello("1.0.0", odyssey_protocol::DATA_SCHEMA_HASH);
        assert!(!streams_refused(&same));
    }

    #[test]
    fn partial_match_keeps_streams_but_unknown_layouts_do_not() {
        let mut peer = hello("1.0.0", [0xAA; 8]);
        peer.extensions.0[2] ^= 1;
        assert!(!streams_refused(&peer));
        peer.extensions.0.clear();
        assert!(streams_refused(&peer));
    }

    #[test]
    fn tracking_needs_every_marker_report_the_product_sends() {
        let mut lite1 = hello("1.0.0", [0xAA; 8]);
        lite1.product_id = ProductId::AtsPro as u16;
        let mut legacy = lite1.clone();
        legacy.product_id = ProductId::AtsVm as u16;
        let sparse = 2 + 4;
        lite1.extensions.0[sparse] ^= 1;
        legacy.extensions.0[sparse] ^= 1;
        assert_eq!(gate(&lite1), DeviceGate::SchemaMismatch);
        assert_eq!(gate(&legacy), DeviceGate::None);
        assert!(!streams_refused(&lite1));
    }

    #[test]
    fn gate_outcomes_are_not_errors() {
        assert!(matches!(
            classify(Ok(Session::UpdateRequired)),
            Ok(Connection::Unserved(Unserved::UpdateRequired, None))
        ));
        assert!(matches!(
            classify(Ok(Session::DesktopUpdateRequired)),
            Ok(Connection::Unserved(Unserved::DesktopUpdateRequired, None))
        ));
        assert!(matches!(
            classify(Err(Error::ConnectOverUsb)),
            Ok(Connection::Unserved(Unserved::ConnectOverUsb, None))
        ));
        assert!(matches!(classify(Err(Error::Closed)), Err(Error::Closed)));
    }

    #[test]
    fn firmware_identity_skips_an_empty_stamp() {
        assert_eq!(firmware_identity(&hello("", [0; 8])), None);
        assert!(firmware_identity(&hello("1.2.3", [0; 8])).is_some());
    }

    #[test]
    fn a_radio_unit_is_listed_with_what_its_hello_says() {
        let mut automatic = hello("1.2.3", odyssey_protocol::DATA_SCHEMA_HASH);
        automatic.capabilities = Capabilities::AUTO_TRANSPORT;
        let manual = hello("1.2.3", odyssey_protocol::DATA_SCHEMA_HASH);
        let mut unreadable = hello("1.2.3", [0xAA; 8]);
        unreadable.extensions.0.clear();
        for (hello, update_only, gate, auto_transport) in [
            (&automatic, false, DeviceGate::None, true),
            (&manual, false, DeviceGate::None, false),
            (&unreadable, false, DeviceGate::SchemaMismatch, false),
            (&unreadable, true, DeviceGate::UpdateRequired, false),
        ] {
            let device = radio_device(
                hello,
                update_only,
                Device::name_bytes("unit"),
                DeviceAvailability::default(),
            );
            assert_eq!(device.gate, gate);
            assert_eq!(device.auto_transport, auto_transport);
            assert_eq!(keeps_streams_per_link(hello), !auto_transport);
            assert_eq!(device.firmware_version, [1, 2, 3]);
            assert!(!device.control && !device.events_connected);
        }
    }

    #[test]
    fn an_unserved_radio_unit_is_listed_under_its_address_with_its_gate_state() {
        for (unserved, state) in [
            (Unserved::ConnectOverUsb, DeviceGate::ConnectOverUsb),
            (
                Unserved::DesktopUpdateRequired,
                DeviceGate::DesktopUpdateRequired,
            ),
        ] {
            let device = unserved_radio_device([7; 6], Device::name_bytes("unit"), unserved);
            assert_eq!(device.uuid, [7; 6], "{unserved:?}");
            assert_eq!(device.gate, state, "{unserved:?}");
            assert!(!device.control, "{unserved:?}");
            assert_eq!(device.dfu, DfuMode::None, "{unserved:?}");
            assert!(!device.events_connected, "{unserved:?}");
            assert!(!device.auto_transport, "{unserved:?}");
            assert!(!device.netcore_known, "{unserved:?}");
            assert_eq!(device.name(), "unit");
        }
    }
}
