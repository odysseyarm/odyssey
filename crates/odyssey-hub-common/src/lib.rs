//! Types shared by the hub server, its client SDKs, and the apps built on them: devices, events,
//! accessories, zeroing, firmware versions, and the settings files in the user config directory.

uniffi::setup_scaffolding!();

pub mod accessory;
pub mod bond;
pub mod config;
pub mod device;
pub mod dongle;
pub mod events;
pub mod firmware_version;
mod hexkeymap;
mod screen_info;
pub mod screens;
pub mod zero;

pub use screen_info::ScreenInfo;
