//! What the hub makes of a connection attempt: a unit to serve, or one it can only list.

use std::str::FromStr as _;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::{FirmwareChannel, FirmwareVersion};
use odyssey_protocol::v1::Hello;
use odyssey_usb::device::{SchemaMismatch, Session, VmDevice, schema_mismatch};
use odyssey_usb::{Error, Result};
use tracing::{info, warn};

/// Set by release builds. A build without it is a development build.
const DESKTOP_BUILD_VERSION: Option<&str> = option_env!("ODYSSEY_BUILD_VERSION");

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
        netcore_release: 0,
        bootloader_version: [0, 0, 0],
    }
}

/// A unit that answered, or the reason it will not be served.
pub(super) enum Connection {
    Ready { device: VmDevice, hello: Box<Hello> },
    Unserved(Unserved),
}

/// Sorts a connection attempt. Only errors that are not a gate outcome stay errors.
pub(super) fn classify(attempt: Result<Session>) -> Result<Connection> {
    match attempt {
        Ok(Session::Ready { device, hello } | Session::UpdateOnly { device, hello }) => {
            Ok(Connection::Ready { device, hello })
        }
        Ok(Session::UpdateRequired) => Ok(Connection::Unserved(Unserved::UpdateRequired)),
        Ok(Session::DesktopUpdateRequired) => {
            info!("A unit requires a newer Odyssey Desktop");
            Ok(Connection::Unserved(Unserved::DesktopUpdateRequired))
        }
        Err(Error::ConnectOverUsb) => Ok(Connection::Unserved(Unserved::ConnectOverUsb)),
        Err(error) => Err(error),
    }
}

/// How the hub treats a unit whose data schema differs from this build's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SchemaVerdict {
    Compatible,
    /// A development build is on one side: warn and carry on.
    Tolerated(SchemaMismatch),
    Refused(SchemaMismatch),
}

fn schema_verdict(hello: &Hello, desktop_is_dev: bool) -> SchemaVerdict {
    let Some(mismatch) = schema_mismatch(hello) else {
        return SchemaVerdict::Compatible;
    };
    if desktop_is_dev || is_dev_build(&hello.firmware_version) {
        SchemaVerdict::Tolerated(mismatch)
    } else {
        SchemaVerdict::Refused(mismatch)
    }
}

fn is_dev_build(version: &str) -> bool {
    FirmwareVersion::from_str(version).is_ok_and(|version| version.channel == FirmwareChannel::Dev)
}

/// Tests act as a release Desktop, so a schema mismatch is refused however the test binary
/// was built.
fn desktop_is_dev() -> bool {
    !cfg!(test) && DESKTOP_BUILD_VERSION.is_none_or(is_dev_build)
}

fn verdict(hello: &Hello) -> SchemaVerdict {
    schema_verdict(hello, desktop_is_dev())
}

/// Whether the hub refuses the report streams of the unit that sent `hello`.
pub(super) fn streams_refused(hello: &Hello) -> bool {
    matches!(verdict(hello), SchemaVerdict::Refused(_))
}

/// The schema state of a unit's device-list entry. Logs a mismatch once, as the unit is listed.
pub(super) fn schema_gate(uuid: [u8; 6], hello: &Hello) -> DeviceGate {
    match verdict(hello) {
        SchemaVerdict::Compatible => DeviceGate::None,
        SchemaVerdict::Tolerated(mismatch) => {
            warn!(
                "Device {uuid:02x?} reports data schema {:02x?}, this build has {:02x?}; a development build is involved, continuing",
                mismatch.unit, mismatch.host
            );
            DeviceGate::None
        }
        SchemaVerdict::Refused(mismatch) => {
            warn!(
                "Device {uuid:02x?} reports data schema {:02x?}, this build has {:02x?}; refusing its report streams",
                mismatch.unit, mismatch.host
            );
            DeviceGate::SchemaMismatch
        }
    }
}

/// The unit's full firmware identity from its `Hello`. `None` for an empty or malformed one.
pub(super) fn firmware_identity(uuid: [u8; 6], hello: &Hello) -> Option<FirmwareVersion> {
    if hello.firmware_version.is_empty() {
        return None;
    }
    match FirmwareVersion::from_str(&hello.firmware_version) {
        Ok(version) => Some(version),
        Err(e) => {
            warn!("Device {uuid:02x?} reported malformed firmware identity: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::FirmwareVersionString;
    use odyssey_protocol::v1::{Capabilities, DeviceKind};

    use super::*;

    fn hello(firmware: &str, hash: [u8; 8]) -> Hello {
        let firmware_version: FirmwareVersionString = firmware.parse().expect("short enough");
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            0x5211,
            [1; 6],
            [1, 0, 0],
            firmware_version,
            Capabilities::default(),
            512,
        )
        .negotiate(odyssey_protocol::v1::HostHello {
            protocol: odyssey_protocol::PROTOCOL_RANGE,
        });
        hello.data_schema_hash = hash;
        hello
    }

    #[test]
    fn matching_schema_is_compatible() {
        let same = hello("1.0.0", odyssey_protocol::DATA_SCHEMA_HASH);
        assert_eq!(schema_verdict(&same, false), SchemaVerdict::Compatible);
    }

    #[test]
    fn mismatch_between_release_builds_is_refused() {
        let other = hello("1.0.0", [0xAA; 8]);
        assert!(matches!(
            schema_verdict(&other, false),
            SchemaVerdict::Refused(_)
        ));
    }

    #[test]
    fn mismatch_with_a_dev_build_on_either_side_is_tolerated() {
        let dev_unit = hello("1.0.1-dev+g0123456789ab", [0xAA; 8]);
        let release_unit = hello("1.0.0", [0xAA; 8]);
        assert!(matches!(
            schema_verdict(&dev_unit, false),
            SchemaVerdict::Tolerated(_)
        ));
        assert!(matches!(
            schema_verdict(&release_unit, true),
            SchemaVerdict::Tolerated(_)
        ));
    }

    #[test]
    fn gate_outcomes_are_not_errors() {
        assert!(matches!(
            classify(Ok(Session::UpdateRequired)),
            Ok(Connection::Unserved(Unserved::UpdateRequired))
        ));
        assert!(matches!(
            classify(Ok(Session::DesktopUpdateRequired)),
            Ok(Connection::Unserved(Unserved::DesktopUpdateRequired))
        ));
        assert!(matches!(
            classify(Err(Error::ConnectOverUsb)),
            Ok(Connection::Unserved(Unserved::ConnectOverUsb))
        ));
        assert!(matches!(classify(Err(Error::Closed)), Err(Error::Closed)));
    }

    #[test]
    fn firmware_identity_skips_an_empty_stamp() {
        assert_eq!(firmware_identity([0; 6], &hello("", [0; 8])), None);
        assert!(firmware_identity([0; 6], &hello("1.2.3", [0; 8])).is_some());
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
