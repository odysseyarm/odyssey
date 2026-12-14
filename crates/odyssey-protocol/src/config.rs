//! Calibration types that firmware stores in flash. Their wire counterparts are
//! [`crate::v1::AccelConfig`] and [`crate::v1::GyroConfig`].

use odyssey_protocol_macros::protocol_type;

/// Accelerometer bias, scale, and report rate as firmware stores them in flash.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AccelConfig {
    /// How often the unit sends an `AccelReport`, in Hz. The sensor may sample faster.
    #[cfg_attr(feature = "minicbor", n(0))]
    pub accel_odr: u16,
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
            accel_odr: 100,
            b_x: 0.0,
            b_y: 0.0,
            b_z: 0.0,
            s_x: 1.0,
            s_y: 1.0,
            s_z: 1.0,
        }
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
