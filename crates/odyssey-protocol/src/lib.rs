//! Postcard wire family `v1` for trackers, dongles, and marker boards. The crate advertises
//! protocol 0.7.0 as three numeric components without a development suffix. `v1` names the wire
//! family and does not mean protocol `SemVer` 1.0.0. Before protocol 1.0, a minor version bump
//! may break compatibility.
//!
//! [`v1`] defines the wire family and [`v1::frame`] defines the framing. [`DEVICE_PROTOCOL`]
//! versions the session and report contract. [`v1::rpc`] identifies each control endpoint by a
//! key built from its path and both payload schemas. Firmware flash storage uses
//! its own types ([`control`], [`wire`], [`legacy`], [`AccelConfig`], [`GyroConfig`]). The `From`
//! impls in [`v1`] convert them to and from wire types, so a change to a wire type cannot corrupt
//! stored settings.
//!
//! An item's `Since` line names the tagged Desktop release that first included it in the Rust API.
//!
//! The [device protocol guide](https://github.com/odysseyarm/odyssey/blob/master/docs/development/protocol.md)
//! describes message layout, command keys, and the rules for starting and changing a session, with
//! byte-level examples.
//! The [report streaming design](https://github.com/odysseyarm/odyssey/blob/master/docs/development/report-streaming.md)
//! describes compact reports, USB and BLE packing, and measurement timing.
// Assumes a little-endian target.
#![no_std]

#[cfg(feature = "std")]
extern crate std;

mod config;
mod device_name;
mod firmware_version;
mod list;
/// Since: Unreleased.
pub mod ota;
mod product_id;
#[cfg(kani)]
mod proofs;
#[cfg(feature = "pyo3")]
mod py;
mod register;
mod reports;
mod schema;
mod version;

/// Since: Odyssey Desktop 0.7.4.
///
pub mod accessory;
/// Since: Unreleased.
///
pub mod bootloader_diagnostics;
/// Since: Odyssey Desktop 0.6.0.
///
pub mod control;
/// Since: Odyssey Desktop 0.7.0.
///
pub mod image;
/// Since: Odyssey Desktop 0.7.5.
///
pub mod legacy;
/// Since: Odyssey Desktop 0.7.4.
///
pub mod marker_control;
/// Since: Unreleased.
///
pub mod marker_hint;
pub mod usb_diagnostics;
/// Since: Unreleased.
///
pub mod v1;
/// Since: Odyssey Desktop 0.6.0.
///
pub mod wire;

pub use config::{AccelConfig, GyroConfig};
pub use device_name::DeviceName;
pub use firmware_version::{FIRMWARE_VERSION_LEN, FirmwareVersion, ParseFirmwareVersionError};
pub use list::List;
pub use product_id::ProductId;
pub use register::{Port, ReadRegisterResponse, Register, WriteRegister};
pub use reports::{
    AccelBatch, AccelReport, BatteryReport, ImpactReport, MarkersReport, SparseMarkersError,
    SparseMarkersReport,
};
pub use version::{
    DATA_SCHEMA_HASH, DEVICE_PROTOCOL, MARKER_PAIRING_STATE_REVISION, OTA_PROTOCOL_REVISION,
    USB_INTERFACE_PROTOCOL,
};
