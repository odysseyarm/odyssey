use odyssey_protocol_macros::protocol_type;

/// Accelerometer calibration.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccelConfig {
    /// Bias per axis, in m/s².
    pub bias: [f32; 3],
    /// Scale per axis.
    pub scale: [f32; 3],
}

/// How often the unit reports IMU data.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImuConfig {
    /// The longest that motion waits before the unit sends it, as a rate in Hz. A camera frame
    /// takes the motion up to it along, so motion usually goes sooner. Each message holds every
    /// sample since the one before it, and a full message goes at once.
    pub report_hz: u16,
}

/// Gyroscope bias.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GyroConfig {
    /// Bias per axis, in rad/s.
    pub bias: [f32; 3],
}

/// Pinhole camera matrix `K` (row-major) and distortion coefficients.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraConfig {
    /// OpenCV `K`, row-major.
    pub matrix: [f32; 9],
    /// OpenCV distortion coefficients.
    pub distortion: [f32; 5],
}

/// Rotation (row-major) and translation between the two cameras.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoConfig {
    /// Rotation matrix, row-major.
    pub rotation: [f32; 9],
    /// Translation vector.
    pub translation: [f32; 3],
}

/// One configuration value, as written by `WriteConfig` and returned by `ReadConfig`.
/// Variants follow [`ConfigId`](super::ConfigId).
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConfigValue {
    /// Impact detection threshold, in m/s².
    ImpactThreshold(u8),
    /// Quiet time after an impact, in milliseconds.
    SuppressMs(u8),
    /// Accelerometer calibration.
    Accel(AccelConfig),
    /// Gyroscope calibration.
    Gyro(GyroConfig),
    /// Near-field camera model.
    CameraNf(CameraConfig),
    /// Wide-field camera model.
    CameraWf(CameraConfig),
    /// Rotation and translation between the cameras.
    StereoIso(StereoConfig),
    /// IMU report rate.
    Imu(ImuConfig),
}
