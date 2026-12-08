//! Protocol wire family `v1`, currently selecting protocol version 0.6.0.
//! `v1` names the negotiated family; it does not mean protocol SemVer 1.0.0 or implementation maturity.
//!
//! Transfers hold length-prefixed messages (see [`frame`]). [`rpc`] gives every request and
//! reply variant its own postcard-rpc key. Control headers carry that eight-byte schema-derived
//! key and a two-byte sequence number. Application handlers use [`HostMsg`], [`UnitMsg`],
//! [`HostToDongle`] and [`DongleToHost`].
//!
//! Compact sensor reports and relay envelopes retain their one-byte tags. Their
//! [`DATA_SCHEMA_HASH`](crate::DATA_SCHEMA_HASH) is calculated at compile time from the report
//! payload schemas and exchanged once in `Hello`.
//!
//! The first request on every link is `Hello`. The host advertises its protocol range and the
//! responder selects an implemented common version. Hosts validate the selection before entering
//! the ready session. A receiver accepts a control message only when its RPC key equals the key
//! of the decoded command.
//!
//! # Evolution
//!
//! Protocol versions have numeric major, minor and patch components. Before protocol 1.0, a minor
//! bump may break compatibility, as may a patch bump for 0.0.x. A request or reply variant is
//! appended after the last variant. The body keeps its postcard variant tag, so inserting,
//! reordering or removing a variant shifts later tags and a peer built without the change refuses
//! every shifted command. Appending leaves the other keys and tags unchanged. A receiver answers
//! a request whose key it does not define, or whose payload does not decode, with
//! `Error::Unsupported`. A requester cannot read such a reply:
//! it is [`Malformed`](frame::Malformed), the host skips it, and the request runs into its timeout.
//! A reply variant is therefore added only for a request the older peer does not send. Renaming a
//! variant or changing its payload changes that key only; supporting both forms requires both
//! variants. The `Hello` and `Ota` payloads are the update path of released units and must keep
//! their keys. Decoders reject truncated and trailing payload bytes. Adding optional fields does
//! not supply implicit defaults. Compact report tags and schemas must remain compatible within
//! the advertised protocol range.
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
