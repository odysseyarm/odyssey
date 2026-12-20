use odyssey_hub_common as common;

/// Device as passed through the C ABI, without the Rust-only availability field.
#[derive(Debug, Clone, PartialEq, Eq)]
#[repr(C)]
pub struct Device {
    pub uuid: [u8; 6],
    pub transport: common::device::Transport,
    /// The hub holds a control link for configuration, pairing and bonds.
    pub control: bool,
    /// The USB firmware update mode available on this link.
    pub dfu: common::device::DfuMode,
    /// The firmware selects USB while plugged into a computer and Bluetooth otherwise.
    /// `SetTransportMode` only reports the link in use.
    pub auto_transport: bool,
    /// The full application version reported by the device, or from its USB descriptor
    /// when the protocol does not expose it. The numeric core may differ from
    /// `firmware_version`: a runtime-only DFU application reports only its major there.
    pub firmware_identity: common::firmware_version::FirmwareVersion,
    /// `[major, minor, patch]`, `[0, 0, 0]` if unknown.
    pub firmware_version: [u32; 3],
    pub events_transport: common::device::EventsTransport,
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
    pub netcore_version: common::firmware_version::FirmwareVersion,
    /// Identity of the installed stage2 bootloader.
    ///
    /// Unknown covers a device whose application predates the property, a bootloader
    /// that predates the version record, and a read that has not completed yet.
    pub bootloader_version: common::firmware_version::FirmwareVersion,
    pub gate: common::device::DeviceGate,
}

impl From<common::device::Device> for Device {
    fn from(d: common::device::Device) -> Self {
        Self {
            uuid: d.uuid,
            transport: d.transport,
            control: d.control,
            dfu: d.dfu,
            auto_transport: d.auto_transport,
            firmware_identity: d.firmware_identity,
            firmware_version: d.firmware_version,
            events_transport: d.events_transport,
            events_connected: d.events_connected,
            product_id: d.product_id,
            name: d.name,
            netcore_known: d.netcore_known,
            netcore_version: d.netcore_version,
            bootloader_version: d.bootloader_version,
            gate: d.gate,
        }
    }
}

impl From<Device> for common::device::Device {
    fn from(d: Device) -> Self {
        Self {
            uuid: d.uuid,
            transport: d.transport,
            control: d.control,
            dfu: d.dfu,
            auto_transport: d.auto_transport,
            firmware_identity: d.firmware_identity,
            firmware_version: d.firmware_version,
            events_transport: d.events_transport,
            events_connected: d.events_connected,
            product_id: d.product_id,
            name: d.name,
            netcore_known: d.netcore_known,
            netcore_version: d.netcore_version,
            bootloader_version: d.bootloader_version,
            gate: d.gate,
            availability: common::device::DeviceAvailability::default(),
        }
    }
}
