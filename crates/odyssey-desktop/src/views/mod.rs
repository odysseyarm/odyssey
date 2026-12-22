//! The app's pages.

mod accessories;
pub(crate) mod calibrate;
mod device_label;
mod home;
pub(crate) mod pairing;
pub(crate) mod screens;
mod settings;
pub(crate) mod zero;

pub(crate) use accessories::AccessoriesView;
pub(crate) use device_label::{device_label_in, dongle_message, gate_message};
pub(crate) use home::{HomeEvent, HomeView};
pub(crate) use pairing::PairingView;
pub(crate) use screens::ScreensView;
pub(crate) use settings::SettingsView;
