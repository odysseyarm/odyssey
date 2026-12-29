//! The app's pages.

mod accessories;
mod app_update_notice;
pub(crate) mod calibrate;
mod device_label;
mod devices;
pub(crate) mod games;
mod home;
pub(crate) mod look_alikes;
pub(crate) mod moves;
pub(crate) mod screens;
mod settings;
pub(crate) mod zero;

pub(crate) use accessories::AccessoriesView;
pub(crate) use device_label::{
    DongleTrackers, device_label_in, dongle_message, dongle_name, gate_message, linux_guide_button,
    name_some,
};
pub(crate) use devices::{DevicesEvent, DevicesLink, DevicesView};
pub(crate) use games::GamesView;
pub(crate) use home::{HomeEvent, HomeView};
pub(crate) use screens::ScreensView;
pub(crate) use settings::SettingsView;
