//! Settings a tracker uses while its flash holds none.
//!
//! Firmware builds its stored defaults from these, and tools that offer to restore the defaults
//! use the same values, so both agree on the units that firmware reads.
//!
//! Since: Unreleased.

use crate::wire::CameraCalibrationParams;

/// Acceleration that counts as an impact, in m/s². The reading includes gravity, so a threshold
/// below 9.81 reports impacts from a tracker at rest.
///
/// Since: Unreleased.
pub const IMPACT_THRESHOLD: u8 = 25;

/// Time after an impact in which no other is reported, in milliseconds.
///
/// Since: Unreleased.
pub const SUPPRESS_MS: u8 = 100;

/// Near-field camera of a legacy two-camera tracker, in units of its 0 to 4095 report grid.
///
/// Since: Unreleased.
pub const LEGACY_NF_CAMERA: CameraCalibrationParams = CameraCalibrationParams {
    camera_matrix: [5896.181, 0.0, 2047.5, 0.0, 5896.181, 2047.5, 0.0, 0.0, 1.0],
    dist_coeffs: [0.0; 5],
};

/// Wide-field camera of a legacy two-camera tracker, in units of its 0 to 4095 report grid.
///
/// Since: Unreleased.
pub const LEGACY_WF_CAMERA: CameraCalibrationParams = CameraCalibrationParams {
    camera_matrix: [
        1434.9723, 0.0, 2036.575, 0.0, 1437.214, 2088.8027, 0.0, 0.0, 1.0,
    ],
    dist_coeffs: [
        0.039_820_533,
        -0.039_933_17,
        0.000_430_060_78,
        -0.001_205_706_6,
        0.005_302_235,
    ],
};

/// The PAG7665QN camera, in 1/64 pixel. Its 320 by 240 pixels see 78° by 62.7°.
///
/// Since: Unreleased.
pub const PAG7665_CAMERA: CameraCalibrationParams = CameraCalibrationParams {
    camera_matrix: [12645.0, 0.0, 10240.0, 0.0, 12601.0, 7680.0, 0.0, 0.0, 1.0],
    dist_coeffs: [0.0; 5],
};

/// Stands for the wide-field camera of a tracker that has only one camera.
///
/// Since: Unreleased.
pub const NO_CAMERA: CameraCalibrationParams = CameraCalibrationParams {
    camera_matrix: [0.0; 9],
    dist_coeffs: [0.0; 5],
};

/// Register values of the PAG7665QN.
///
/// Since: Unreleased.
pub mod pag7665 {
    /// Exposure register: 4000 µs with the LED always on. Bit 7 is `LED_Always_ON`, bits 6:0 are
    /// the exposure time in 100 µs.
    ///
    /// Since: Unreleased.
    pub const EXPOSURE: u8 = 0x80 | 0x28;
    /// Analog gain register: 16x.
    ///
    /// Since: Unreleased.
    pub const GAIN: u8 = 4;
    /// Light threshold register.
    ///
    /// Since: Unreleased.
    pub const LIGHT_THRESHOLD: u8 = 120;
    /// Area of the smallest object that is reported.
    ///
    /// Since: Unreleased.
    pub const AREA_MIN: u16 = 10;
    /// Area of the largest object that is reported. The DSP drops larger ones, so exposure keeps
    /// tracked spots away from this limit.
    ///
    /// Since: Unreleased.
    pub const AREA_MAX: u16 = 300;
    /// Circle R lower bound, the datasheet's default.
    ///
    /// Since: Unreleased.
    pub const CIRCLE_R_MIN: u8 = 0x1A;
    /// Circle R upper bound, the datasheet's default.
    ///
    /// Since: Unreleased.
    pub const CIRCLE_R_MAX: u8 = 0x26;
    /// Circle K lower bound, the datasheet's default.
    ///
    /// Since: Unreleased.
    pub const CIRCLE_K_MIN: u8 = 0x17;
    /// Circle K upper bound, the datasheet's default.
    ///
    /// Since: Unreleased.
    pub const CIRCLE_K_MAX: u8 = 0x1D;
    /// Frames per second.
    ///
    /// Since: Unreleased.
    pub const FRAME_RATE: u8 = 180;
}
