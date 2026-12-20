//! Client for the Odyssey hub, the service that runs on the same computer and owns the
//! connections to trackers, dongles, and accessories.
//!
//! [`client::Client`] connects to the hub's local gRPC socket. [`tracking_history`] keeps recent
//! tracking events and finds the one nearest a timestamp.

/// The hub connection, per-device calls, and the types they return.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
pub mod client;
mod dongle;
mod error;
/// A ring buffer of recent tracking events.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
pub mod tracking_history;
