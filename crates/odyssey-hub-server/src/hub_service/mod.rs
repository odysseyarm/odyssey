//! What the hub does for the programs that use it.
//!
//! [`HubService`] has a function for each of these things. Desktop runs the hub in its own process
//! and calls them directly. Every other program sends its calls over the local socket, where `rpc`
//! turns them into calls of the same functions.

mod accessory_info;
mod apps;
mod device;
mod error;
mod screen_groups;
mod service;
mod shot_lookbacks;
mod task_sender;

pub(crate) use apps::AppUse;
pub use device::HubDevice;
#[cfg(test)]
pub(crate) use error::Task;
pub use error::{DeviceFailure, HubError};
#[cfg(test)]
pub(crate) use service::tests::hub;
pub(crate) use service::updates;
pub use service::{HubService, MarkerHold};
pub(crate) use shot_lookbacks::ShotLookbacks;
