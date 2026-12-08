//! Protocol wire family `v1`, currently selecting protocol version 0.6.0.
//! `v1` names the negotiated family; it does not mean protocol SemVer 1.0.0 or implementation maturity.
//!
//! Transfers hold length-prefixed messages (see [`frame`]). [`rpc`] defines separate tracker and
//! dongle control endpoints, with stable `Hello` endpoints for session initialization. Control
//! headers carry an eight-byte schema-derived key and a two-byte sequence number. Application
//! handlers use [`HostMsg`], [`UnitMsg`], [`HostToDongle`] and [`DongleToHost`].
//!
//! Compact sensor reports and relay envelopes retain their one-byte tags. Their
//! [`DATA_SCHEMA_HASH`](crate::DATA_SCHEMA_HASH) is calculated at compile time from the report
//! payload schemas and exchanged once in `Hello`.
//!
//! The first request on every link is `Hello`. The host advertises its protocol range and the
//! responder selects an implemented common version. Hosts validate the selection before entering
//! the ready session. Control schemas are checked by the RPC key before decoding.
//!
//! # Evolution
//!
//! Protocol versions have numeric major, minor and patch components. Before protocol 1.0, a minor
//! bump may break compatibility, as may a patch bump for 0.0.x. A changed RPC schema has a different
//! key and requires an explicit implementation if both forms must be supported. Decoders reject
//! truncated and trailing payload bytes. Adding optional fields does not supply implicit defaults.
//! Compact report tags and schemas must remain compatible within the advertised protocol range.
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

#[cfg(feature = "serde")]
pub mod rpc;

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
