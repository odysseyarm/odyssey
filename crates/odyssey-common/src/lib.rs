//! Calibration types shared by the hub, Desktop, the SDKs and the tracking code.
//!
//! Holds [`ScreenCalibration`], the OpenCV calibration structs in [`ocv_types`] and, with the
//! `std` feature, the measured `ScreenSurface` and readers and writers for OpenCV camera and
//! stereo calibration JSON.

#![cfg_attr(all(not(feature = "std"), not(test)), no_std)]

#[cfg(feature = "std")]
mod calibration_json;
#[cfg(feature = "std")]
mod intrinsics_convert;
pub mod ocv_types;
mod screen_calibration;
mod screen_id;
#[cfg(feature = "std")]
mod screen_surface;

#[cfg(feature = "std")]
pub use calibration_json::{
    get_intrinsics_from_opencv_camera_calibration_json,
    get_isometry_from_opencv_stereo_calibration_json, write_opencv_minimal_camera_calibration_json,
    write_opencv_minimal_stereo_calibration_json,
};
#[cfg(feature = "std")]
pub use intrinsics_convert::ros_opencv_intrinsics_type_convert;
#[cfg(feature = "std")]
pub use screen_calibration::screen_file_name;
pub use screen_calibration::{
    EDGE_MARKERS, MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration, ScreenCalibrationError,
    ScreenCorners,
};
pub use screen_id::{MAX_SCREEN_ID, ScreenId};
#[cfg(feature = "std")]
pub use screen_surface::{
    MAX_GRID_DIMENSION, MAX_GRID_VERTICES, ScreenSurface, ScreenSurfaceError, SurfaceHit,
    triangle_hit,
};
