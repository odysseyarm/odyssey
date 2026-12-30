//! Firmware update UI for individual devices.
//!
//! Update state lives in a shared `Arc<Mutex<HashMap>>`. The update itself runs
//! on the tokio runtime, outside any view's lifetime, and views redraw when the
//! manager's ticker fires. Its claim follows the future through cancellation,
//! and task panics become failures instead of leaving a device claimed forever.
//! Every image must be nonempty and match its manifest size before DFU starts.
//!
//! An ATS Lite running its application updates through the app's OTA receiver,
//! over USB or Bluetooth. Stage2 USB DFU recovers a unit that sits in stage2.
//! `update_record.rs` keeps what an update has written so a recovery can resume.

mod bootloader;
mod device_firmware_update;
mod dfu_session;
mod dongle_task;
mod dongle_update;
mod downloads;
mod netcore;
mod poll_window;
mod recover_device;
mod update_available;
mod update_check;
mod update_manager;
mod update_notes;
mod update_record;
mod update_state;
mod update_task;
mod updating_device_row;

pub(crate) use device_firmware_update::{UpdateNote, device_firmware_update, update_note};
pub(crate) use dongle_update::{dongle_discovery_error, dongle_updates};
pub(crate) use update_check::desktop_version;
pub(crate) use update_manager::{FirmwareUpdateManager, UpdateTicker};
pub(crate) use update_state::percent_complete;
pub(crate) use updating_device_row::updating_device_row;
