mod connection;
mod context;
mod handler;
mod hub_manager;
pub(crate) mod image_stream;
mod manager;
mod marker_hint_sender;
mod messages;
pub(crate) mod native_ble;
mod netcore_probe;
mod sensor_streams;
mod tracking;
/// Since: Odyssey Desktop 0.7.0.
#[cfg(feature = "tracking-regression")]
#[path = "../tracking_regression/mod.rs"]
pub mod tracking_regression;
mod transport_selection;
mod usb_probe;

#[cfg(feature = "sim")]
pub(crate) use manager::Simulation;
pub(crate) use manager::device_tasks;
pub(crate) use messages::{
    DeviceTaskMessage, DongleInfo, DongleState, DongleTaskMessage, ImageRenewals, Message,
    SystemPairingOutcome,
};
