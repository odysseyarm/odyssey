//! The Odyssey hub: the service that owns the connections to trackers, dongles and
//! accessories and serves them to clients over gRPC on a local socket.
//!
//! [`run_server()`] runs it. The `odyssey-hub` binary and Desktop both embed it. [`firmware`]
//! holds the firmware update logic the apps share, and [`policy`] what an administrator has
//! switched off.

mod accessories;
mod accessory_store;
mod bind_local_socket;
mod device_list;
mod device_tasks;
mod dongle_list;
pub mod firmware;
mod local_socket_stream;
mod log_spans;
mod look_alikes;
mod message;
mod message_forwarder;
mod migration;
pub mod policy;
mod run_server;
mod screen_group_store;
mod screen_watch;
mod server;
mod server_error;
#[cfg(feature = "sim")]
pub mod sim;
mod startup_config;
mod tracker_settings;

#[cfg(feature = "tracking-regression")]
pub use device_tasks::tracking_regression;
pub use local_socket_stream::LocalSocketStream;
pub use message::Message;
/// Server startup entry point and options.
pub use run_server::{ServerOptions, run_server};
pub use screen_watch::lock_calibrations_blocking;
pub use server_error::ServerError;
