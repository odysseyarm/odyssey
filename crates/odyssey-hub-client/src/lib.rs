//! Client for the Odyssey hub service, which runs on the same computer as a part of Odyssey Desktop
//! and owns the connections to trackers, dongles, and accessories.
//!
//! [`session::Session`] is for games and other programs with a loop: it connects in the background
//! and has the newest state for each frame. [`client::Client`] has every call, for async code.
//! [`tracking_history`] keeps recent tracking events and finds the one nearest a timestamp.

/// The hub connection, per-device calls, and the types they return.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
pub mod client;
mod error;
/// A connection for programs with a loop, such as games.
///
/// Since: Unreleased.
pub mod session;
/// A ring buffer of recent tracking events.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
pub mod tracking_history;
