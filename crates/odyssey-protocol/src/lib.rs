//! Messages and framing for the protocol between a host and Odyssey trackers, dongles, and
//! marker boards.
//!
//! This version of the crate speaks protocol 0.10.0 in the Postcard wire family `v1`. A protocol
//! version has three numeric components and no development suffix. `v1` is the name of the wire
//! family, not protocol `SemVer` 1.0.0. Before protocol 1.0, a minor version bump may break
//! compatibility.
//!
//! - [`v1`] defines the wire family, [`v1::frame`] the framing, and [`v1::rpc`] the key that
//!   identifies each control endpoint by its path and both payload schemas.
//! - [`DEVICE_PROTOCOL`] is the version of the session and report contract.
//! - [`control`], [`wire`], [`legacy`], [`AccelConfig`], and [`GyroConfig`] are the types
//!   that firmware stores in flash. The `From` impls in [`v1`] convert them to and from
//!   wire types, so a change to a wire type cannot corrupt stored settings.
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
mod imu_batch;
mod list;
mod motion_clock;
pub mod ota;
mod product_id;
#[cfg(kani)]
mod proofs;
#[cfg(feature = "pyo3")]
mod py;
mod register;
mod register_value;
mod reports;
mod schema;
mod version;

pub mod accessory;
pub mod bootloader_diagnostics;
/// BLE bonds and the transport mode as firmware stores them in flash, and the tracker's BLE
/// identifiers.
///
/// Since: Odyssey Desktop 0.6.0.
pub mod control;
pub mod defaults;
pub mod image;
pub mod legacy;
pub mod link;
pub mod marker_control;
pub mod marker_hint;
pub mod pag7665;
pub mod paj7025;
pub mod usb_diagnostics;
pub mod v1;
pub mod wire;
#[cfg(all(test, feature = "std", feature = "serde"))]
mod wire_snapshot;

pub use config::{AccelConfig, GyroConfig};
pub use device_name::DeviceName;
pub use firmware_version::{FIRMWARE_VERSION_LEN, FirmwareVersion, ParseFirmwareVersionError};
pub use imu_batch::{ImuBatch, ImuBatcher, ImuSample};
pub use list::List;
pub use motion_clock::MotionClock;
pub use product_id::{ProductId, USB_VENDOR_ID};
pub use register::{Port, ReadRegisterResponse, Register, WriteRegister};
pub use reports::{
    BatteryReport, ImpactReport, ImuReport, MarkersReport, SparseMarkersError, SparseMarkersReport,
    SpotFeature, SpotsReport,
};
pub use version::{
    DATA_SCHEMA_HASH, DEVICE_PROTOCOL, MARKER_PAIRING_STATE_REVISION, OTA_PROTOCOL_REVISION,
    USB_INTERFACE_PROTOCOL,
};
