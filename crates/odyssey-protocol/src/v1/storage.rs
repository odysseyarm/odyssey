//! Conversions between wire types and the types firmware keeps on flash.
//!
//! The two sets are kept separate so that a change to one cannot corrupt the other.

use nalgebra::Isometry3;
use opencv_ros_camera::RosOpenCvIntrinsicsPod;

use super::{
    AccelConfig, BondRecord, CameraConfig, Error, GyroConfig, ImuConfig, StereoConfig,
    TransportMode,
};
use crate::control::BondEntry;
use crate::control::device::TransportMode as StoredTransportMode;
use crate::wire::{CameraCalibrationParams, StereoCalibrationParams};

impl From<crate::AccelConfig> for AccelConfig {
    fn from(stored: crate::AccelConfig) -> Self {
        Self {
            bias: [stored.b_x, stored.b_y, stored.b_z],
            scale: [stored.s_x, stored.s_y, stored.s_z],
        }
    }
}

impl From<AccelConfig> for crate::AccelConfig {
    fn from(wire: AccelConfig) -> Self {
        Self {
            b_x: wire.bias[0],
            b_y: wire.bias[1],
            b_z: wire.bias[2],
            s_x: wire.scale[0],
            s_y: wire.scale[1],
            s_z: wire.scale[2],
        }
    }
}

impl From<crate::ImuConfig> for ImuConfig {
    fn from(stored: crate::ImuConfig) -> Self {
        Self {
            report_hz: stored.report_hz,
        }
    }
}

impl From<ImuConfig> for crate::ImuConfig {
    fn from(wire: ImuConfig) -> Self {
        Self {
            report_hz: wire.report_hz,
        }
    }
}

impl From<crate::GyroConfig> for GyroConfig {
    fn from(stored: crate::GyroConfig) -> Self {
        Self {
            bias: [stored.b_x, stored.b_y, stored.b_z],
        }
    }
}

impl From<GyroConfig> for crate::GyroConfig {
    fn from(wire: GyroConfig) -> Self {
        Self {
            b_x: wire.bias[0],
            b_y: wire.bias[1],
            b_z: wire.bias[2],
        }
    }
}

impl From<CameraCalibrationParams> for CameraConfig {
    fn from(stored: CameraCalibrationParams) -> Self {
        Self {
            matrix: stored.camera_matrix,
            distortion: stored.dist_coeffs,
        }
    }
}

impl From<CameraConfig> for CameraCalibrationParams {
    fn from(wire: CameraConfig) -> Self {
        Self {
            camera_matrix: wire.matrix,
            dist_coeffs: wire.distortion,
        }
    }
}

impl From<StereoCalibrationParams> for StereoConfig {
    fn from(stored: StereoCalibrationParams) -> Self {
        Self {
            rotation: stored.r,
            translation: stored.t,
        }
    }
}

impl From<StereoConfig> for StereoCalibrationParams {
    fn from(wire: StereoConfig) -> Self {
        Self {
            r: wire.rotation,
            t: wire.translation,
        }
    }
}

impl From<CameraConfig> for RosOpenCvIntrinsicsPod<f32> {
    fn from(wire: CameraConfig) -> Self {
        CameraCalibrationParams::from(wire).into()
    }
}

impl From<RosOpenCvIntrinsicsPod<f32>> for CameraConfig {
    fn from(pod: RosOpenCvIntrinsicsPod<f32>) -> Self {
        CameraCalibrationParams::from(pod).into()
    }
}

impl From<StereoConfig> for Isometry3<f32> {
    fn from(wire: StereoConfig) -> Self {
        StereoCalibrationParams::from(wire).into()
    }
}

impl From<Isometry3<f32>> for StereoConfig {
    fn from(isometry: Isometry3<f32>) -> Self {
        StereoCalibrationParams::from(isometry).into()
    }
}

impl From<BondEntry> for BondRecord {
    fn from(stored: BondEntry) -> Self {
        Self {
            addr: stored.bd_addr,
            ltk: stored.ltk,
            security_level: stored.security_level,
            bonded: stored.is_bonded,
            irk: stored.irk,
        }
    }
}

impl From<BondRecord> for BondEntry {
    fn from(wire: BondRecord) -> Self {
        Self {
            bd_addr: wire.addr,
            ltk: wire.ltk,
            security_level: wire.security_level,
            is_bonded: wire.bonded,
            irk: wire.irk,
        }
    }
}

impl From<StoredTransportMode> for TransportMode {
    fn from(stored: StoredTransportMode) -> Self {
        match stored {
            StoredTransportMode::Usb => Self::Usb,
            StoredTransportMode::Ble => Self::Ble,
        }
    }
}

impl TryFrom<TransportMode> for StoredTransportMode {
    type Error = Error;

    fn try_from(wire: TransportMode) -> Result<Self, Error> {
        match wire {
            TransportMode::Usb => Ok(Self::Usb),
            TransportMode::Ble => Ok(Self::Ble),
            TransportMode::Unknown(_) => Err(Error::InvalidArgument),
        }
    }
}
