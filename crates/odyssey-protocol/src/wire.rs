//! Camera calibration types that firmware stores in flash. Their wire counterparts are
//! [`crate::v1::CameraConfig`] and [`crate::v1::StereoConfig`].
//!
//! Since: Odyssey Desktop 0.6.0.

use odyssey_common::ocv_types::{MinimalStereoCalibrationParams, OpenCVMatrix3, OpenCVMatrix3x1};
use odyssey_protocol_macros::protocol_type;
use opencv_ros_camera::RosOpenCvIntrinsicsPod;

/// Intrinsics of one camera: the camera matrix and distortion coefficients.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Debug, PartialEq)]
pub struct CameraCalibrationParams {
    #[cfg_attr(feature = "minicbor", n(0))]
    pub camera_matrix: [f32; 9],
    #[cfg_attr(feature = "minicbor", n(1))]
    pub dist_coeffs: [f32; 5],
}

/// The wire `camera_matrix` is OpenCV's `K` in row-major order. The pod stores `p` and `k`
/// in column-major order. `rect` is the identity and the rest of `p` is derived, which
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

/// Rotation `r` and translation `t` between the two cameras of a stereo pair.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Debug, PartialEq)]
pub struct StereoCalibrationParams {
    #[cfg_attr(feature = "minicbor", n(0))]
    pub r: [f32; 9],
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
