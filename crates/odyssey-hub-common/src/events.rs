//! Events the hub streams to clients: per-device IMU, tracking, impact, battery, zero and
//! pairing events, and dongle pairing results.

#[repr(C)]
#[derive(Clone, Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "almost every event is a DeviceEvent, so a box would allocate on each tracking update"
)]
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
    /// The time of the pose on the tracker's motion clock, in microseconds. It wraps.
    pub timestamp: u32,
    pub aimpoint: nalgebra::Vector2<f32>,
    /// The tracker, whatever its zero.
    pub pose: Pose,
    /// Where the zeroed sight line starts and points. Its −Z axis meets the screen at `aimpoint`.
    /// Equal to `pose` without a zero, or from a hub that does not send it.
    pub aim_pose: Pose,
    pub distance: f32,
    pub screen_id: odyssey_common::ScreenId,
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
