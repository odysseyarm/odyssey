//! The [`Device`] record the hub reports for each unit, with its transport, firmware versions,
//! update mode, feature availability, and compatibility gate.

use odyssey_protocol::DeviceName;

use crate::firmware_version::FirmwareVersion;

#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Wired USB.
    Usb,
    /// BLE through a mux dongle.
    UsbMux,
    /// UDP through a mux. Not implemented.
    UdpMux,
    /// The hub reported a transport this client does not recognize.
    Unknown,
}

/// The USB firmware update mode available on the device.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DfuMode {
    /// The hub has no USB firmware update path for this device, or reported one this client does
    /// not recognize.
    #[default]
    None,
    /// The device is in its bootloader.
    Bootloader,
    /// The application accepts a USB DFU detach request.
    Application,
}

/// Why the hub limits service for a device.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DeviceGate {
    /// The hub imposes no compatibility restriction.
    #[default]
    None,
    /// Firmware predates postcard format generation 1. The hub neither controls nor streams the
    /// unit and sends it nothing. It can only be updated over USB DFU.
    UpdateRequired,
    /// The firmware's minimum supported wire-protocol version exceeds this Desktop build's
    /// maximum supported wire-protocol version. The hub sends no traffic until Desktop is updated.
    DesktopUpdateRequired,
    /// The unit is reached over Bluetooth or a dongle and does not answer the postcard-generation
    /// handshake. It has to be connected over USB to be updated. The hub neither controls nor
    /// streams it.
    ConnectOverUsb,
    /// The unit's marker reports are incompatible with this Desktop, so tracking is
    /// unavailable. Control and any compatible reports still work.
    SchemaMismatch,
    /// The hub reported a gate this client does not recognize.
    Unknown,
    /// The device is plugged in over USB, but the user may not open it. This happens on Linux
    /// without the udev rules for Odyssey devices.
    NoUsbPermission,
    /// The device is plugged in over USB, but another program uses it.
    UsbInUse,
    /// The device is reached through a dongle whose firmware is too old for this Desktop. The dongle
    /// needs the update, not the device. The hub neither controls nor streams it until then.
    DongleUpdateRequired,
}
/// Whether the hub knows a device supports a feature.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Availability {
    /// The device does not report feature support, as with legacy firmware.
    #[default]
    Unknown,
    /// The device supports the feature.
    Available,
    /// The device does not support the feature.
    Unavailable,
}
/// Availability of features exposed by a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeviceAvailability {
    pub tracking: Availability,
    pub alignment: Availability,
    pub rename: Availability,
    pub camera_settings: Availability,
    pub battery: Availability,
    /// The control link takes nRF DFU data objects. Unknown or unavailable means USB DFU recovery.
    pub firmware_update: Availability,
}

/// How the device sends events and sensor data.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventsTransport {
    /// Over USB.
    Wired,
    /// Over BLE.
    Bluetooth,
    /// The hub reported a transport this client does not recognize.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct Device {
    pub uuid: [u8; 6],
    pub transport: Transport,
    /// The hub holds a control link for configuration, pairing and bonds.
    pub control: bool,
    /// The USB firmware update mode available on this link.
    pub dfu: DfuMode,
    /// The full application version reported by the device, or from its USB descriptor
    /// when the protocol does not expose it. The numeric core may differ from
    /// `firmware_version`: a runtime-only DFU application reports only its major there.
    pub firmware_identity: FirmwareVersion,
    /// `[major, minor, patch]`, `[0, 0, 0]` if unknown.
    pub firmware_version: [u32; 3],
    pub events_transport: EventsTransport,
    /// True while events and sensor data are arriving.
    pub events_connected: bool,
    /// USB application PID (0x520F VM, 0x5210 Lite, 0x5211 Lite1, 0x5212 Mux, 0x5213 marker
    /// board), 0 if unknown.
    pub product_id: u16,
    /// NUL-terminated UTF-8, at most 32 bytes plus the NUL. C layout: `uint8_t name[33]`.
    pub name: [u8; 33],
    /// [`Self::netcore_version`] is a settled reading, not a read still in progress.
    pub netcore_known: bool,
    /// Identity of the nRF5340 net core (BLE controller) firmware.
    ///
    /// Unknown covers a device whose application predates the property, a net core
    /// that does not report one, and a read that has not completed yet. An unknown
    /// version only means "reported none" when [`Self::netcore_known`] is true. A net
    /// core that reports only a release counter `N` is `0.0.N`.
    pub netcore_version: FirmwareVersion,
    /// Identity of the installed stage2 bootloader.
    ///
    /// Unknown covers a device whose application predates the property, a bootloader
    /// that predates the version record, and a read that has not completed yet.
    pub bootloader_version: FirmwareVersion,
    /// Availability of device features exposed to Desktop.
    pub availability: DeviceAvailability,
    pub gate: DeviceGate,
}

impl Device {
    /// Returns a value for [`Self::name`], with `s` cut to whole characters that fit.
    pub fn name_bytes(s: &str) -> [u8; 33] {
        let name = DeviceName::from_str_lossy(s);
        let mut buf = [0u8; 33];
        buf[..name.len()].copy_from_slice(name.as_bytes());
        buf
    }

    pub fn name(&self) -> &str {
        let nul = self.name.iter().position(|&b| b == 0).unwrap_or(33);
        std::str::from_utf8(&self.name[..nul]).unwrap_or("")
    }

    /// Returns `true` if both snapshots have the same `uuid`, meaning the same physical
    /// device, whatever their name, capabilities, firmware version or connection state.
    ///
    /// Use it instead of `==` for identity lookups, such as matching the `Device` in an
    /// event against the known device list.
    pub fn uuid_eq(&self, other: &Self) -> bool {
        self.uuid == other.uuid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_too_long_is_cut_before_a_character() {
        let mut expected = [0; 33];
        expected[..31].fill(b'a');
        assert_eq!(
            Device::name_bytes(&format!("{}\u{e9}", "a".repeat(31))),
            expected
        );
        expected[31] = b'a';
        assert_eq!(Device::name_bytes(&"a".repeat(40)), expected);
    }
}
