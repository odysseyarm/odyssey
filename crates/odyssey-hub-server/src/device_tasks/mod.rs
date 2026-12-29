//! The device side of the hub: the tasks that find units and dongles, talk to them, and
//! report to the server.
//!
//! `device_tasks` runs the USB scan loop (`manager`), which starts a handler task per unit
//! (`handler`) and a hub manager per dongle (`hub_manager`). They report to the server with
//! `Message` and take commands as `DeviceTaskMessage` and `DongleTaskMessage`.

mod availability;
mod connection;
mod context;
mod device_handles;
mod handler;
mod hub_manager;
pub(crate) mod image_stream;
mod link_health;
mod manager;
mod marker_hint_sender;
mod messages;
pub(crate) mod native_ble;
mod netcore_probe;
mod sensor_streams;
mod tracking;
#[cfg(feature = "tracking-regression")]
#[path = "../tracking_regression/mod.rs"]
pub mod tracking_regression;
mod transport_selection;
mod usb_probe;

pub(crate) use context::SavedSettings;
pub(crate) use handler::check_exposure;
#[cfg(feature = "sim")]
pub(crate) use manager::Simulation;
pub(crate) use manager::device_tasks;
#[cfg(test)]
pub(crate) use messages::BondedTracker;
pub(crate) use messages::{
    AccessoryReply, DeviceTaskMessage, DongleInfo, DongleState, DongleTaskMessage, ImageRenewals,
    Message, Reply, SystemPairingOutcome, TaskError,
};
