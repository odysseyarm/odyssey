//! The settings of a simulated unit that a host reads and writes.

use odyssey_protocol::defaults;
use odyssey_protocol::v1::{
    AccelConfig, CameraConfig, ConfigId, ConfigValue, Error, GyroConfig, ShotDetectionMode,
    ShotDetectionModes, StereoConfig,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Configs {
    impact_threshold: u8,
    pub(crate) suppress_ms: u8,
    pub(crate) shot_detection_mode: ShotDetectionMode,
    accel: AccelConfig,
    gyro: GyroConfig,
    pub(crate) camera_nf: CameraConfig,
    camera_wf: CameraConfig,
    stereo_iso: StereoConfig,
}

impl Configs {
    pub(crate) fn shot_detection_modes(&self) -> ShotDetectionModes {
        let available = [ShotDetectionMode::Threshold, ShotDetectionMode::Smart];
        ShotDetectionModes::from_saved(Some(self.shot_detection_mode.code()), available)
    }

    pub(crate) fn new(camera: CameraConfig) -> Self {
        Self {
            impact_threshold: defaults::IMPACT_THRESHOLD,
            suppress_ms: defaults::SUPPRESS_MS,
            shot_detection_mode: ShotDetectionMode::Threshold,
            accel: odyssey_protocol::AccelConfig::default().into(),
            gyro: GyroConfig::default(),
            camera_nf: camera,
            camera_wf: camera,
            stereo_iso: nalgebra::Isometry3::<f32>::identity().into(),
        }
    }

    pub(crate) fn read(&self, id: ConfigId) -> Result<ConfigValue, Error> {
        Ok(match id {
            ConfigId::ImpactThreshold => ConfigValue::ImpactThreshold(self.impact_threshold),
            ConfigId::SuppressMs => ConfigValue::SuppressMs(self.suppress_ms),
            ConfigId::Accel => ConfigValue::Accel(self.accel),
            ConfigId::Gyro => ConfigValue::Gyro(self.gyro),
            ConfigId::CameraNf => ConfigValue::CameraNf(self.camera_nf),
            ConfigId::CameraWf => ConfigValue::CameraWf(self.camera_wf),
            ConfigId::StereoIso => ConfigValue::StereoIso(self.stereo_iso),
            ConfigId::Unknown(_) => return Err(Error::Unsupported),
        })
    }

    pub(crate) fn write(&mut self, value: ConfigValue) {
        match value {
            ConfigValue::ImpactThreshold(value) => self.impact_threshold = value,
            ConfigValue::SuppressMs(value) => self.suppress_ms = value,
            ConfigValue::Accel(value) => self.accel = value,
            ConfigValue::Gyro(value) => self.gyro = value,
            ConfigValue::CameraNf(value) => self.camera_nf = value,
            ConfigValue::CameraWf(value) => self.camera_wf = value,
            ConfigValue::StereoIso(value) => self.stereo_iso = value,
        }
    }
}
