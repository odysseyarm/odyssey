// Without std, `f32::round` is only available through nalgebra's libm-backed trait.
#[cfg(all(not(feature = "std"), not(test)))]
use nalgebra::ComplexField as _;
use odyssey_common::ocv_types::{MinimalStereoCalibrationParams, OpenCVMatrix3, OpenCVMatrix3x1};
use odyssey_protocol_macros::protocol_type;
use opencv_ros_camera::RosOpenCvIntrinsicsPod;

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Debug, PartialEq)]
pub struct AccelConfig {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "serde", serde(default = "default_accel_odr"))]
    #[cfg_attr(feature = "minicbor", n(0))]
    pub accel_odr: u16,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(2))]
    pub b_x: f32,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(3))]
    pub b_y: f32,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(4))]
    pub b_z: f32,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(5))]
    pub s_x: f32,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(6))]
    pub s_y: f32,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(7))]
    pub s_z: f32,
}

#[cfg(feature = "serde")]
fn default_accel_odr() -> u16 {
    100
}

impl Default for AccelConfig {
    fn default() -> Self {
        Self {
            accel_odr: 200,
            b_x: 0.0,
            b_y: 0.0,
            b_z: 0.0,
            s_x: 1.0,
            s_y: 1.0,
            s_z: 1.0,
        }
    }
}

impl From<super::AccelConfig> for AccelConfig {
    fn from(value: super::AccelConfig) -> Self {
        Self {
            accel_odr: value.accel_odr,
            b_x: value.b_x,
            b_y: value.b_y,
            b_z: value.b_z,
            s_x: value.s_x,
            s_y: value.s_y,
            s_z: value.s_z,
        }
    }
}

impl From<AccelConfig> for super::AccelConfig {
    fn from(value: AccelConfig) -> Self {
        Self {
            accel_odr: value.accel_odr,
            b_x: value.b_x,
            b_y: value.b_y,
            b_z: value.b_z,
            s_x: value.s_x,
            s_y: value.s_y,
            s_z: value.s_z,
        }
    }
}

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Debug, PartialEq)]
pub struct CameraCalibrationParams {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(0))]
    pub camera_matrix: [f32; 9],
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(1))]
    pub dist_coeffs: [f32; 5],
}

/// Wire `camera_matrix` is OpenCV's `K`, row-major. The pod stores `p`/`k`
/// column-major. `rect` is the identity and the rest of `p` is derived, which
/// is what `RosOpenCvIntrinsics::from_params_with_distortion` reconstructs.
impl From<CameraCalibrationParams> for RosOpenCvIntrinsicsPod<f32> {
    fn from(value: CameraCalibrationParams) -> Self {
        let m = value.camera_matrix;
        let (fx, skew, cx, fy, cy) = (m[0], m[1], m[2], m[4], m[5]);
        Self {
            p: [fx, 0.0, 0.0, skew, fy, 0.0, cx, cy, 1.0, 0.0, 0.0, 0.0],
            k: [fx, 0.0, 0.0, skew, fy, 0.0, cx, cy, 1.0],
            distortion: value.dist_coeffs,
            rect: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        }
    }
}

impl From<RosOpenCvIntrinsicsPod<f32>> for CameraCalibrationParams {
    fn from(value: RosOpenCvIntrinsicsPod<f32>) -> Self {
        let p = value.p;
        Self {
            camera_matrix: [p[0], p[3], p[6], p[1], p[4], p[7], p[2], p[5], p[8]],
            dist_coeffs: value.distortion,
        }
    }
}

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Debug, PartialEq)]
pub struct StereoCalibrationParams {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(0))]
    pub r: [f32; 9],
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(1))]
    pub t: [f32; 3],
}

impl Default for StereoCalibrationParams {
    fn default() -> Self {
        Self {
            r: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            t: [0.0, 0.0, 0.0],
        }
    }
}

impl From<StereoCalibrationParams> for nalgebra::Isometry3<f32> {
    fn from(value: StereoCalibrationParams) -> Self {
        MinimalStereoCalibrationParams {
            r: OpenCVMatrix3 { data: value.r },
            t: OpenCVMatrix3x1 { data: value.t },
        }
        .into()
    }
}

impl From<nalgebra::Isometry3<f32>> for StereoCalibrationParams {
    fn from(value: nalgebra::Isometry3<f32>) -> Self {
        let value = MinimalStereoCalibrationParams::from(value);
        Self {
            r: value.r.data,
            t: value.t.data,
        }
    }
}

// lite1 stores this same layout on flash.
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Debug, PartialEq)]
pub enum GeneralConfig {
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(0))]
    ImpactThreshold(#[cfg_attr(feature = "minicbor", n(0))] u8),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(1))]
    SuppressMs(#[cfg_attr(feature = "minicbor", n(0))] u8),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(2))]
    AccelConfig(#[cfg_attr(feature = "minicbor", n(0))] AccelConfig),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(3))]
    GyroConfig(#[cfg_attr(feature = "minicbor", n(0))] super::GyroConfig),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(4))]
    CameraModelNf(#[cfg_attr(feature = "minicbor", n(0))] CameraCalibrationParams),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(5))]
    CameraModelWf(#[cfg_attr(feature = "minicbor", n(0))] CameraCalibrationParams),
    /// Since: Odyssey Desktop 0.6.0.
    ///
    /// Wire baseline: device protocol 0.1.4.
    #[cfg_attr(feature = "minicbor", n(6))]
    StereoIso(#[cfg_attr(feature = "minicbor", n(0))] StereoCalibrationParams),
}

impl From<super::GeneralConfig> for GeneralConfig {
    fn from(value: super::GeneralConfig) -> Self {
        match value {
            super::GeneralConfig::ImpactThreshold(x) => Self::ImpactThreshold(x),
            super::GeneralConfig::SuppressMs(x) => Self::SuppressMs(x),
            super::GeneralConfig::AccelConfig(x) => Self::AccelConfig(x.into()),
            super::GeneralConfig::GyroConfig(x) => Self::GyroConfig(x),
            super::GeneralConfig::CameraModelNf(x) => Self::CameraModelNf(x.into()),
            super::GeneralConfig::CameraModelWf(x) => Self::CameraModelWf(x.into()),
            super::GeneralConfig::StereoIso(x) => Self::StereoIso(x.into()),
        }
    }
}

impl From<GeneralConfig> for super::GeneralConfig {
    fn from(value: GeneralConfig) -> Self {
        match value {
            GeneralConfig::ImpactThreshold(x) => Self::ImpactThreshold(x),
            GeneralConfig::SuppressMs(x) => Self::SuppressMs(x),
            GeneralConfig::AccelConfig(x) => Self::AccelConfig(x.into()),
            GeneralConfig::GyroConfig(x) => Self::GyroConfig(x),
            GeneralConfig::CameraModelNf(x) => Self::CameraModelNf(x.into()),
            GeneralConfig::CameraModelWf(x) => Self::CameraModelWf(x.into()),
            GeneralConfig::StereoIso(x) => Self::StereoIso(x.into()),
        }
    }
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(super) struct AccelReport {
    timestamp: u32,
    accel: [i16; 3],
    gyro: [i16; 3],
    duration_us: u32,
}
const _: () = assert!(size_of::<AccelReport>() == 20);

// accel: x, y, z, 2048 = 1g
// gyro: x, y, z, 16.4 = 1dps
impl From<super::AccelReport> for AccelReport {
    fn from(value: super::AccelReport) -> Self {
        Self {
            timestamp: value.timestamp,
            accel: value.accel.data.0[0].map(|a| (a / 9.806_65 * 2048.0).round() as i16),
            gyro: value.gyro.data.0[0].map(|g| (g.to_degrees() * 16.4).round() as i16),
            duration_us: value.duration_us,
        }
    }
}

impl From<AccelReport> for super::AccelReport {
    fn from(value: AccelReport) -> Self {
        Self {
            timestamp: value.timestamp,
            accel: value.accel.map(|a| f32::from(a) / 2048.0 * 9.806_65).into(),
            gyro: value
                .gyro
                .map(|g| (f32::from(g) / 16.4).to_radians())
                .into(),
            duration_us: value.duration_us,
        }
    }
}
