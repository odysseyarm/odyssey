//! The device's configuration as one value.
//!
//! The wire protocol reads a setting at a time ([`ConfigId`]). [`GeneralSettings`]
//! collects all of them, and `read_with` is the reader behind `VmDevice::read_all_config`
//! (`vm_device.rs`), which passes its single-setting `read_config`.

use nalgebra::Isometry3;
use odyssey_common::ocv_types::{MinimalCameraCalibrationParams, OpenCVMatrix3, OpenCVMatrix5x1};
use odyssey_protocol::v1::{ConfigId, ConfigValue};
use odyssey_protocol::{AccelConfig, GyroConfig, ImuConfig};
use opencv_ros_camera::RosOpenCvIntrinsics;

use crate::{Error, Result};

/// Default impact threshold of a device that has none stored.
const DEFAULT_IMPACT_THRESHOLD: u8 = 100;
/// Default time, in milliseconds, impacts are suppressed after one registers.
const DEFAULT_SUPPRESS_MS: u8 = 100;

/// Pinhole parameters used until a device reports its calibration: a 500 px
/// focal length, principal point at (320, 240), no distortion.
fn default_camera_intrinsics() -> RosOpenCvIntrinsics<f32> {
    MinimalCameraCalibrationParams {
        camera_matrix: OpenCVMatrix3 {
            data: [
                500.0, 0.0, 320.0, // fx, 0, cx
                0.0, 500.0, 240.0, // 0, fy, cy
                0.0, 0.0, 1.0, // 0, 0, 1
            ],
        },
        dist_coeffs: OpenCVMatrix5x1 {
            data: [0.0, 0.0, 0.0, 0.0, 0.0], // no distortion
        },
    }
    .into()
}

/// Every configuration value of a device in one struct.
///
/// The device protocol hands them out one [`ConfigId`] at a time. Calibrations are the types
/// firmware and the hub store, and the wire types convert to them.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GeneralSettings {
    pub impact_threshold: u8,
    pub suppress_ms: u8,
    pub accel_config: AccelConfig,
    pub imu_config: ImuConfig,
    pub gyro_config: GyroConfig,
    pub camera_model_nf: RosOpenCvIntrinsics<f32>,
    pub camera_model_wf: RosOpenCvIntrinsics<f32>,
    pub stereo_iso: Isometry3<f32>,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            impact_threshold: DEFAULT_IMPACT_THRESHOLD,
            suppress_ms: DEFAULT_SUPPRESS_MS,
            accel_config: AccelConfig::default(),
            imu_config: ImuConfig::default(),
            gyro_config: GyroConfig::default(),
            camera_model_nf: default_camera_intrinsics(),
            camera_model_wf: default_camera_intrinsics(),
            stereo_iso: Isometry3::identity(),
        }
    }
}

impl GeneralSettings {
    /// Reads every setting with `read_config`, which asks the device for one [`ConfigId`] over
    /// whichever channel the caller has.
    ///
    /// Reads run in sequence. A reply of the wrong [`ConfigValue`] variant is an error, and a
    /// camera model that does not convert fails with `InvalidCameraModel`.
    pub(super) async fn read_with<Read>(
        mut read_config: impl FnMut(ConfigId) -> Read,
    ) -> Result<Self>
    where
        Read: Future<Output = Result<ConfigValue>>,
    {
        let impact_threshold = read_config(ConfigId::ImpactThreshold).await?;
        let suppress_ms = read_config(ConfigId::SuppressMs).await?;
        let accel_config = read_config(ConfigId::Accel).await?;
        let imu_config = read_config(ConfigId::Imu).await?;
        let gyro_config = read_config(ConfigId::Gyro).await?;
        let camera_model_nf = read_config(ConfigId::CameraNf).await?;
        let camera_model_wf = read_config(ConfigId::CameraWf).await?;
        let stereo_iso = read_config(ConfigId::StereoIso).await?;

        let ConfigValue::ImpactThreshold(impact_threshold) = impact_threshold else {
            return Err(Error::unexpected(&impact_threshold));
        };
        let ConfigValue::SuppressMs(suppress_ms) = suppress_ms else {
            return Err(Error::unexpected(&suppress_ms));
        };
        let ConfigValue::Accel(accel_config) = accel_config else {
            return Err(Error::unexpected(&accel_config));
        };
        let ConfigValue::Imu(imu_config) = imu_config else {
            return Err(Error::unexpected(&imu_config));
        };
        let ConfigValue::Gyro(gyro_config) = gyro_config else {
            return Err(Error::unexpected(&gyro_config));
        };
        let ConfigValue::CameraNf(camera_model_nf) = camera_model_nf else {
            return Err(Error::unexpected(&camera_model_nf));
        };
        let ConfigValue::CameraWf(camera_model_wf) = camera_model_wf else {
            return Err(Error::unexpected(&camera_model_wf));
        };
        let ConfigValue::StereoIso(stereo_iso) = stereo_iso else {
            return Err(Error::unexpected(&stereo_iso));
        };

        Ok(Self {
            impact_threshold,
            suppress_ms,
            accel_config: accel_config.into(),
            imu_config: imu_config.into(),
            gyro_config: gyro_config.into(),
            camera_model_nf: camera_intrinsics_from_wire(camera_model_nf.into())?,
            camera_model_wf: camera_intrinsics_from_wire(camera_model_wf.into())?,
            stereo_iso: stereo_iso.into(),
        })
    }
}

fn camera_intrinsics_from_wire(
    pod: opencv_ros_camera::RosOpenCvIntrinsicsPod<f32>,
) -> Result<RosOpenCvIntrinsics<f32>> {
    RosOpenCvIntrinsics::try_from(pod).map_err(|e| Error::InvalidCameraModel(e.to_string()))
}
