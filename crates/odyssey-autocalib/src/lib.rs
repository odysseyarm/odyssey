//! Screen calibration, fitted from a tracker's guided aims or measured with a depth camera.
//!
//! [`manual`] fits a flat screen and a tracker's sight line from guided aims. Automatic
//! calibration has a depth camera look at the screen while the screen shows a known dot
//! pattern.
//!
//! The depth image gives the screen's plane in metric units, the color image
//! gives the pattern's pose within that plane, and the infrared image gives the
//! positions of the tracker markers. [`solve`] turns those into the
//! [`odyssey_common::ScreenCalibration`] the hub consumes.
//!
//! Camera access goes through [`camera::CameraBackend`], so the algorithm runs
//! against the [`synthetic`] backend in tests and against real hardware through
//! [`orbbec`], which loads the Orbbec SDK at run time and works without it
//! being installed until a camera is actually needed.

pub mod board;
pub mod camera;
pub mod display;
pub mod imu;
pub mod manual;
pub mod markers;
// A web page has no libraries to load at run time.
#[cfg(not(target_family = "wasm"))]
#[expect(
    unsafe_code,
    reason = "Orbbec SDK FFI: the bindgen bindings and the run-time loader"
)]
pub mod orbbec;
pub mod pattern;
pub mod phone;
pub mod placement;
pub mod plane;
pub mod session;
pub mod solve;
pub mod synthetic;
