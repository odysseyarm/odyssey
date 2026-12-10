//! Negotiated postcard wire family `v1` for trackers, the dongle and the marker board, and the
//! accessory, OTA and marker payloads they carry. This crate currently advertises protocol
//! version 0.6.0, encoded as three numeric components without a development suffix. `v1` does
//! not mean protocol `SemVer` 1.0.0 or implementation maturity. Before protocol 1.0, a minor bump
//! may break compatibility.
//!
//! [`v1`] defines this negotiated postcard family and [`v1::frame`] the framing.
//! [`DEVICE_PROTOCOL`] versions the whole protocol. [`v1::rpc`] keys each control command by its
//! schema and `tests/schema_evolution.rs` checks schema mismatch rejection. Firmware flash storage keeps
//! its own types ([`control`], [`wire`], [`legacy`], [`AccelConfig`], [`GyroConfig`]), converted by
//! [`v1`]'s `From` impls, so a change to a wire type cannot corrupt stored settings.
//!
//! `Since` dates Rust API availability by tagged Desktop release.
//!
//! The [device protocol guide](https://github.com/odysseyarm/odyssey/blob/master/docs/development/protocol.md)
//! describes message layout, command keys, session start and change rules with byte-level examples.
//! The [report streaming design](https://github.com/odysseyarm/odyssey/blob/master/docs/development/report-streaming.md)
//! describes compact reports, USB and BLE packing and measurement timing.
// Assumes a little-endian target.
#![no_std]

#[cfg(feature = "std")]
extern crate std;

mod config;
mod device_name;
mod firmware_version_string;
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
/// Since: Unreleased.
///
pub mod usb_diagnostics;
/// Since: Unreleased.
///
pub mod v1;
/// Since: Odyssey Desktop 0.6.0.
///
pub mod wire;

pub use config::{AccelConfig, GyroConfig};
pub use device_name::DeviceName;
pub use firmware_version_string::{FirmwareVersionString, FirmwareVersionStringError};
pub use list::List;
pub use product_id::ProductId;
pub use register::{Port, ReadRegisterResponse, Register, WriteRegister};
pub use reports::{
    AccelBatch, AccelReport, BatteryReport, ImpactReport, MarkersReport, SparseMarkersError,
    SparseMarkersReport,
};
pub use version::{
    DATA_SCHEMA_HASH, DEVICE_PROTOCOL, MARKER_PAIRING_STATE_REVISION, OTA_PROTOCOL_REVISION,
    PROTOCOL_RANGE, USB_INTERFACE_PROTOCOL,
};
