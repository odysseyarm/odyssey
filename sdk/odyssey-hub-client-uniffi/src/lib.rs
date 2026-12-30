//! Python and C# bindings for the Odyssey hub client, generated with UniFFI.
//!
//! # Validation
//!
//! Records passed in from foreign code are validated before conversion. UUIDs must have six
//! bytes, firmware versions must have three components, accessory keys must
//! fit in 48 bits, and accessory assignments, when present, must be nonzero. An
//! invalid record returns `ClientError::InvalidArgument`, never a panic or a silently
//! truncated identity.
//!
//! # Errors
//!
//! `NotConnected` means no connection has been established, or the client is closed.
//! `RpcFailure` keeps the original typed gRPC status. `ConnectionFailure` keeps the typed
//! source of local socket and transport failures. `StreamEnd` means the stream closed. It is
//! not a server error.

uniffi::setup_scaffolding!();

/// The client, its streams, and its errors.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod client;
/// Records shared with foreign code: devices, events, screens, and accessories.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod ffi_common;
/// Vector and matrix types used in events and calls.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod funny;
/// A connection for apps with a loop, such as games.
///
/// Since: UniFFI SDK 0.5.0.
pub mod session;
/// A history of one device's recent tracking events.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
pub mod tracking_history;
