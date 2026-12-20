//! Events the hub streams to clients: per-device IMU, tracking, impact, battery, zero and
//! pairing events, and dongle pairing results.

#[repr(C)]
#[derive(Clone, Debug)]
pub enum Event {
    DeviceEvent(DeviceEvent),
    DonglePairingResult {
        dongle_id: String,
        success: bool,
        paired_address: [u8; 6],
        paired_name: String,
        error: String,
    },
}

#[repr(C)]
#[derive(Clone, Debug)]
pub struct DeviceEvent(pub crate::device::Device, pub DeviceEventKind);

#[repr(C)]
#[derive(Clone, Debug)]
pub enum DeviceEventKind {
    ImuEvent(ImuEvent),
    TrackingEvent(TrackingEvent),
    ImpactEvent(ImpactEvent),
    ZeroResult(bool),
    SaveZeroResult(bool),
    /// The event's device carries its updated state.
    StateChanged,
    PairingResult {
        success: bool,
        paired_address: [u8; 6],
        paired_name: String,
        error: String,
    },
    BatteryEvent(BatteryEvent),
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub rotation: nalgebra::Matrix3<f32>,
    pub translation: nalgebra::Matrix3x1<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ImuEvent {
    pub timestamp: u32,
    pub accel: nalgebra::Vector3<f32>,
    pub gyro: nalgebra::Vector3<f32>,
    pub euler_angles: nalgebra::Vector3<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TrackingEvent {
    pub timestamp: u32,
    pub aimpoint: nalgebra::Vector2<f32>,
    pub pose: Pose,
    pub distance: f32,
    pub screen_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ImpactEvent {
    pub timestamp: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BatteryEvent {
    pub percent: u8,
    pub charging: bool,
}
