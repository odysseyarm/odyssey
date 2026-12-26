//! Calibration and report-rate types that firmware stores in flash. Their wire counterparts are
//! [`crate::v1::AccelConfig`], [`crate::v1::GyroConfig`], and [`crate::v1::ImuConfig`].

use odyssey_protocol_macros::protocol_type;

/// Accelerometer bias and scale as firmware stores them in flash.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccelConfig {
    // CBOR index 0 held the report rate in settings saved by earlier firmware. It stays unused so
    // that decoding skips it and the other indices keep their meaning.
    #[cfg_attr(feature = "minicbor", n(1))]
    pub b_x: f32,
    #[cfg_attr(feature = "minicbor", n(2))]
    pub b_y: f32,
    #[cfg_attr(feature = "minicbor", n(3))]
    pub b_z: f32,
    #[cfg_attr(feature = "minicbor", n(4))]
    pub s_x: f32,
    #[cfg_attr(feature = "minicbor", n(5))]
    pub s_y: f32,
    #[cfg_attr(feature = "minicbor", n(6))]
    pub s_z: f32,
}

impl Default for AccelConfig {
    fn default() -> Self {
        Self {
            b_x: 0.0,
            b_y: 0.0,
            b_z: 0.0,
            s_x: 1.0,
            s_y: 1.0,
            s_z: 1.0,
        }
    }
}

/// How often the unit reports IMU data, as firmware stores it in flash.
///
/// Since: Unreleased.
#[protocol_type]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImuConfig {
    /// The longest that motion waits before the unit sends it, as a rate in Hz. A camera frame
    /// takes the motion up to it along, so motion usually goes sooner. Each message holds every
    /// sample since the one before it, and a full message goes at once.
    #[cfg_attr(feature = "minicbor", n(0))]
    pub report_hz: u16,
}

impl Default for ImuConfig {
    fn default() -> Self {
        Self { report_hz: 100 }
    }
}

/// Gyroscope bias as firmware stores it in flash.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct GyroConfig {
    #[cfg_attr(feature = "minicbor", n(0))]
    pub b_x: f32,
    #[cfg_attr(feature = "minicbor", n(1))]
    pub b_y: f32,
    #[cfg_attr(feature = "minicbor", n(2))]
    pub b_z: f32,
}
