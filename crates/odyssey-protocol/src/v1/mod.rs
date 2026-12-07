//! Protocol wire family `v1`, currently selecting protocol version 0.6.0.
//! `v1` names the negotiated family; it does not mean protocol SemVer 1.0.0 or implementation maturity.
//!
//! Postcard is the only wire codec. A transfer holds length-prefixed messages (see [`frame`]).
//! There is one flat enum per direction and device class: [`HostMsg`] and [`UnitMsg`] for
//! trackers, [`HostToDongle`] and [`DongleToHost`] for the dongle. A request carries a
//! non-zero `u16` id inside the request, and its response echoes it. The first request on every
//! link is `Hello`: the host advertises its protocol range, and the response reports the device
//! range plus the selected implemented version, or `None` when no common version exists. Hosts
//! validate that selection against both ranges before entering the ready session.
//!
//! Protocol versions use numeric major, minor and patch components without development
//! suffixes. Before protocol 1.0, a minor bump may break compatibility. From protocol 1.0
//! onward, minor bumps append compatible message variants or tail `Option` fields, and patch
//! bumps change no encoding.
//! # Evolution
//!
//! `tests/schema_evolution.rs` enforces these rules against `tests/fixtures/v1-schema.json`:
//!
//! - Variants are append-only. They are never reordered or removed.
//! - Struct fields are frozen, except for a struct that is the direct, last payload of a message
//!   variant: it may gain fields at its end, and every appended field is an `Option`. Nested
//!   structs, list elements and anything not in tail position are frozen, because readers parse
//!   messages back to back and an older reader must stay aligned.
//! - A change that alters [`DATA_SCHEMA_HASH`](crate::DATA_SCHEMA_HASH) needs a new
//!   [`DEVICE_PROTOCOL`](crate::DEVICE_PROTOCOL) entry in `tests/fixtures/data-schema-hashes.json`.
//!
//! Code enums (`DeviceKind`, `PropId`, `Error`, ...) encode as a varint `u16` and decode an
//! unlisted code to `Unknown`.

#[macro_use]
mod macros;
mod bonds;
mod capabilities;
mod codes;
mod config;
mod dongle;
mod hello;
mod limits;
mod ota;
mod storage;
mod tracker;
mod vendor;

#[cfg(feature = "serde")]
pub mod frame;

pub use bonds::{BondRecord, BondRef, BondSlot, BondedDevice, PairingResult, PairingStart};
pub use capabilities::Capabilities;
pub use codes::{
    ConfigId, DeviceKind, Error, OtaCode, OtaImage, PairingError, PropId, Stream, StreamAction,
    TransportMode,
};
pub use config::{AccelConfig, CameraConfig, ConfigValue, GyroConfig, StereoConfig};
pub use dongle::{
    Channel, DongleRequest, DongleResponse, DongleToHost, HostToDongle, MAX_DEVICES, UpdateBondName,
};
pub use hello::{Hello, HostHello, ProtocolRange};
pub use limits::{
    BLE_SDU, DONGLE_RX, DONGLE_TX, EP0_TRANSFER, MAX_HELLO_TRANSFER, MAX_MESSAGE,
    MAX_RELAYED_TRANSFER, UNIT_USB_RX,
};
pub use ota::{MAX_OTA_DATA, OtaBegin, OtaData, OtaRequest, OtaStatus};
pub use tracker::{HostMsg, Prop, Request, Response, StreamUpdate, UnitMsg};
pub use vendor::{Vendor, VendorData};
