use crate::firmware_version::FirmwareVersion;

/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Wired USB.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    Usb,
    /// BLE through a mux dongle.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    UsbMux,
    /// UDP through a mux. Not implemented.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    UdpMux,
}

/// The USB firmware update mode available on the device.
///
/// Since: Unreleased.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DfuMode {
    /// The hub has no USB firmware update path for this device.
    ///
    /// Since: Unreleased.
    #[default]
    None,
    /// The device is in its bootloader.
    ///
    /// Since: Unreleased.
    Bootloader,
    /// The application accepts a USB DFU detach request.
    ///
    /// Since: Unreleased.
    Application,
}

/// Why the hub limits service for a device.
///
/// Since: Unreleased.
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DeviceGate {
    /// The hub imposes no compatibility restriction.
    ///
    /// Since: Unreleased.
    #[default]
    None,
    /// Firmware predates postcard format generation 1. The hub neither controls nor streams the unit
    /// and sends it nothing; it can only be updated over USB DFU.
    /// Since: Unreleased.
    UpdateRequired,
    /// The firmware's minimum supported wire-protocol version exceeds this Desktop build's
    /// maximum supported wire-protocol version. The hub sends no traffic until Desktop is updated.
    /// Since: Unreleased.
    DesktopUpdateRequired,
    /// The unit is reached over Bluetooth or a dongle and does not answer the postcard-generation
    /// handshake. It has to be connected over USB to be updated; the hub neither controls nor streams it.
    /// Since: Unreleased.
    ConnectOverUsb,
    /// The unit and this Desktop disagree about the data schema on the same protocol
    /// version, so the hub refuses its report streams. Control still works.
    ///
    /// Since: Unreleased.
    SchemaMismatch,
    /// The hub reported a gate this client does not recognize.
    ///
    /// Since: Unreleased.
    Unknown,
}

/// How the device sends events and sensor data.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[repr(u8)]
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventsTransport {
    /// Over USB.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    Wired,
    /// Over BLE.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    Bluetooth,
}

/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct Device {
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub uuid: [u8; 6],
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub transport: Transport,
    /// The hub holds a control link for configuration, pairing and bonds.
    ///
    /// Since: Unreleased.
    pub control: bool,
    /// The USB firmware update mode available on this link.
    ///
    /// Since: Unreleased.
    pub dfu: DfuMode,
    /// The firmware selects USB while plugged into a computer and Bluetooth otherwise.
    /// `SetTransportMode` only reports the link in use.
    ///
    /// Since: Unreleased.
    pub auto_transport: bool,
    /// The full application version reported by the device, or from its USB descriptor
    /// when the protocol does not expose it. The numeric core may differ from
    /// `firmware_version`: a runtime-only DFU application reports only its major there.
    ///
    /// Since: Odyssey Desktop (unreleased).
    pub firmware_identity: FirmwareVersion,
    /// `[major, minor, patch]`, `[0, 0, 0]` if unknown.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub firmware_version: [u32; 3],
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub events_transport: EventsTransport,
    /// True while events and sensor data are arriving.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub events_connected: bool,
    /// USB application PID (0x520F VM, 0x5210 Lite, 0x5211 Lite1, 0x5212 Mux, 0x5213 marker board), 0 if unknown.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub product_id: u16,
    /// NUL-terminated UTF-8, at most 32 bytes plus the NUL. C layout: `uint8_t name[33]`.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub name: [u8; 33],
    /// [`Self::netcore_version`] is a settled reading, not a read still in progress.
    ///
    /// Since: Unreleased.
    pub netcore_known: bool,
    /// Identity of the nRF5340 net core (BLE controller) firmware.
    ///
    /// Unknown covers a device whose application predates the property, a net core
    /// that does not report one, and a read that has not completed yet. An unknown
    /// version only means "reported none" when [`Self::netcore_known`] is true. A net
    /// core that reports only a release counter `N` is `0.0.N`.
    ///
    /// Since: Unreleased.
    pub netcore_version: FirmwareVersion,
    /// Identity of the installed stage2 bootloader.
    ///
    /// Unknown covers a device whose application predates the property, a bootloader
    /// that predates the version record, and a read that has not completed yet.
    ///
    /// Since: Unreleased.
    pub bootloader_version: FirmwareVersion,
    /// Why the hub limits service for this device.
    ///
    /// Since: Unreleased.
    pub gate: DeviceGate,
}

impl Device {
    /// A `[u8; 33]` name buffer holding the first 32 bytes of `s`, for struct literals.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn name_bytes(s: &str) -> [u8; 33] {
        let mut buf = [0u8; 33];
        let bytes = s.as_bytes();
        let len = bytes.len().min(32);
        buf[..len].copy_from_slice(&bytes[..len]);
        buf
    }

    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn name(&self) -> &str {
        let nul = self.name.iter().position(|&b| b == 0).unwrap_or(33);
        std::str::from_utf8(&self.name[..nul]).unwrap_or("")
    }

    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn set_name(&mut self, s: &str) {
        self.name = [0u8; 33];
        let bytes = s.as_bytes();
        let len = bytes.len().min(32);
        self.name[..len].copy_from_slice(&bytes[..len]);
    }

    /// True if both snapshots have the same `uuid`, meaning the same physical device,
    /// whatever their name, capabilities, firmware version or connection state.
    ///
    /// Use it instead of `==` for identity lookups, such as matching the `Device` in an
    /// event against the known device list.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn uuid_eq(&self, other: &Self) -> bool {
        self.uuid == other.uuid
    }
}
