//! Automatic calibration: a phone or a depth camera measures the screen and the
//! tracker markers while this app shows a dot pattern, and the result is saved
//! as a screen calibration.
//!
//! [`open`] starts the guided task in the main workspace. Only the measurement
//! pattern opens on the selected display. The workspace retains its selections.

mod attempt_bundle;
mod attempt_button;
mod calibrate_automatic;
mod camera_support;
mod choose_markers;
pub(crate) mod hand_measure;
pub(crate) mod hints;
mod illustrations;
pub(crate) mod kind;
mod markers;
mod measuring;
pub(crate) mod method;
pub(crate) mod pattern_window;
mod phone;
mod position;
mod problem;
pub(crate) mod quality;
pub(crate) mod reference;
mod reference_helper;
mod review;
mod scale_board_info;
pub(crate) mod screens;
mod sdk_download;
pub(crate) mod settings;
mod setup;
mod ui;
mod upright;
pub(crate) mod wizard;
pub(crate) mod worker;

pub(crate) use calibrate_automatic::CalibrateAutomaticView;
use gpui::App;

use crate::cli::CalibrateArgs;

pub(crate) fn open(args: Option<CalibrateArgs>, cx: &mut App) {
    crate::shell::show_calibration(args, cx);
}
