//! Wire family `v1`, which every device uses.
//!
//! `v1` is the name of the wire format, not protocol `SemVer` 1.0.0.
//!
//! Transfers hold length-prefixed messages (see [`frame`]). The channel a transfer arrives on
//! selects its decoder. [`rpc`] assigns a four-byte key to each control endpoint based on its
//! path and both payload schemas, and to each event based on its topic path and payload schema.
//! The key selects the payload decoder. Successful replies echo the request key and ID. The
//! command, reply, and message enum tags are not transmitted.
//!
//! Compact sensor reports travel on the data channel with one-byte tags and no header. Their
//! [`DATA_SCHEMA_HASH`](crate::DATA_SCHEMA_HASH) is calculated at compile time from the report
//! payload schemas and exchanged once in `Hello`.
//!
//! The first request on every link is `Hello`. Each peer advertises its numeric protocol version.
//! Peers in the same compatibility family can use normal control messages and check the report
//! schema.
//! The OTA revision is independent of that check.
//!
//! Since: Unreleased.
//!
//! # Evolution
//!
//! A new endpoint or event does not affect other keys. A receiver answers an unknown request key
//! or malformed payload with `Error::Unsupported` under the request ID, and skips an event whose
//! key it does not define. Requests with an unreadable header are skipped. Changing either
//! payload schema changes the key, so a mismatch is caught before the handler runs.
//! Keep the `Hello`, `Error`, and baseline OTA schemas and paths stable across control breaks.
//! Compact report tags and schemas stay compatible within a protocol family.
//!
//! Code enums (`DeviceKind`, `PropId`, `Error`, ...) encode as a varint `u16` and decode an
//! unlisted code to `Unknown`.

#[macro_use]
mod macros;
mod bonds;
mod capabilities;
pub(crate) mod codes;
mod config;
mod dongle;
mod hello;
mod limits;
mod links;
mod ota;
mod report_kind;
mod shot_detection;
mod storage;
mod streams;
mod tracker;
mod vendor;

#[cfg(feature = "serde")]
pub mod frame;

#[cfg(feature = "serde")]
pub mod rpc;

/// Maximum number of endpoint keys in one supported-endpoints response.
pub const MAX_SUPPORTED_ENDPOINTS: usize = 32;

/// A control key as sent on the wire: postcard-rpc's 4-byte fold of the 8-byte schema hash.
///
/// Since: Unreleased.
pub type WireKey = [u8; 4];

pub use bonds::{BondRecord, BondRef, BondSlot, BondedDevice, PairingResult, PairingStart};
pub use capabilities::Capabilities;
pub use codes::{
    ConfigId, DeviceKind, Error, PairingError, PropId, ShotDetectionMode, Stream, StreamAction,
};
pub use config::{AccelConfig, CameraConfig, ConfigValue, GyroConfig, StereoConfig};
pub use dongle::{
    Channel, DongleRequest, DongleResponse, DongleToHost, HostToDongle, MAX_DEVICES,
    MarkerOtaExchange, MarkerOtaReply, UpdateBondName,
};
pub use hello::{HELLO_EXTENSIONS_LEN, Hello, HostHello};
pub use limits::{
    BLE_SDU, DONGLE_RX, DONGLE_TX, EP0_TRANSFER, MAX_HELLO_TRANSFER, MAX_MESSAGE,
    MAX_RELAYED_TRANSFER, UNIT_USB_RX,
};
pub use links::{Link, PerLink};
pub use ota::{MAX_OTA_DATA, MAX_OTA_FRAME, OtaRequest, OtaStatus};
pub use report_kind::{ReportKind, ReportSupport};
pub use shot_detection::{MAX_SHOT_DETECTION_MODES, ShotDetectionModes};
pub use streams::{StreamSet, Streams};
pub use tracker::{HostMsg, Prop, Request, Response, StreamUpdate, TrackingExposure, UnitMsg};
pub use vendor::{Vendor, VendorData};
