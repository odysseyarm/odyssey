//! Records passed in from foreign code are validated before conversion.
//!
//! UUIDs must have six bytes, firmware versions must have three components, accessory keys must
//! fit in 48 bits, and accessory assignments, when present, must be nonzero. An
//! invalid record returns `ClientError::InvalidArgument`, never a panic or a silently
//! truncated identity.
//!
//! `NotConnected` means no connection has been established. `RpcFailure` keeps
//! the original typed gRPC status. `ConnectionFailure` keeps the typed source of
//! local socket and transport failures. `StreamEnd` means the stream closed. It is
//! not a server error.
//!
uniffi::setup_scaffolding!();

/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod client;
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod ffi_common;
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod funny;
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod tracking_history;
