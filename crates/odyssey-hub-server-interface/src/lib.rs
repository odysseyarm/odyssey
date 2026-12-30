//! Protobuf interface of the Odyssey hub server, plus conversions between the
//! generated types and `odyssey-hub-common`.

mod conversions;
mod failure;
mod proto;

pub use conversions::{camera_from_wire, camera_to_wire, version_from_wire};
pub use failure::{
    accessory_problem, failure_reason, status_with_accessory_problem, status_with_reason,
};
pub use proto::*;

/// The name of the socket that the hub listens on. On Windows it is a pipe under `\\.\pipe\`.
///
/// Released SDKs have this and [`SOCKET_PATH`] built in, so neither can change.
pub const SOCKET_NAME: &str = "@odyhub.sock";

/// Where the socket is on a system that has no names for sockets, such as macOS.
pub const SOCKET_PATH: &str = "/tmp/odyhub.sock";
