//! The Odyssey hub service: it owns the connections to trackers, dongles and accessories, and serves
//! them to other programs over gRPC on a local socket.
//!
//! [`run_server()`] runs it. The `odyssey-hub` binary and Desktop both embed it. Desktop calls the
//! functions of [`HubService`] directly, and the socket turns the calls of other programs into the
//! same ones. [`firmware`]
//! holds the firmware update logic the apps share, and [`policy`] what an administrator has
//! switched off.

mod accessories;
mod accessory_store;
mod bind_local_socket;
mod device_list;
mod device_tasks;
mod dongle_list;
pub mod firmware;
mod hub_service;
mod local_socket_stream;
mod log_spans;
mod look_alikes;
mod message;
mod message_forwarder;
mod migration;
pub mod policy;
mod rpc;
mod run_server;
mod screen_group_store;
mod screen_watch;
mod server_error;
#[cfg(feature = "sim")]
pub mod sim;
mod startup_config;
mod tracker_settings;

pub use device_tasks::ImpactSetting;
pub use device_tasks::image_stream::{ImageError, ImageFrames};
#[cfg(feature = "tracking-regression")]
pub use device_tasks::tracking_regression;
pub use hub_service::{DeviceFailure, HubDevice, HubError, HubService, MarkerHold};
pub use local_socket_stream::LocalSocketStream;
pub use message::{Message, Started};
/// Server startup entry point and options.
pub use run_server::{ServerOptions, run_server};
pub use screen_watch::lock_calibrations_blocking;
pub use server_error::ServerError;
