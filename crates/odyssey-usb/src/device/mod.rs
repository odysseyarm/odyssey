mod control_transfer;
mod general_settings;
mod hex_address;
#[cfg(target_os = "linux")]
mod l2cap_transport;
mod mux_accessory;
mod mux_device;
mod mux_transport;
mod request_table;
mod retry;
mod session;
mod transport;
mod transport_links;
mod usb_bulk_io;
mod vm_connection_info;
mod vm_device;

/// Since: Odyssey Desktop 0.6.0.
pub use general_settings::GeneralSettings;
/// Since: Odyssey Desktop 0.6.0.
pub use mux_device::{DeviceSnapshot, MuxDevice, PairingEvent};
/// Since: Odyssey Desktop 0.6.0.
pub use odyssey_protocol::ProductId;
/// Since: Unreleased.
pub use session::{SchemaMismatch, Session, schema_mismatch};
/// Since: Odyssey Desktop 0.6.0.
pub use vm_connection_info::VmConnectionInfo;
/// Since: Unreleased.
pub use vm_device::MarkerReport;
/// Since: Odyssey Desktop 0.6.0.
pub use vm_device::{StreamKind, VmDevice};
