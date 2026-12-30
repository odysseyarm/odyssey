use odyssey_hub_common as common;

use crate::funny::{Matrix3f32, Matrix3x1f32, Vector2f32, Vector3f32};

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone)]
#[expect(
    clippy::large_enum_variant,
    reason = "C gets one by pointer, and a box has no layout that C knows"
)]
pub enum Event {
    DeviceEvent(DeviceEvent),
}

/// The battery level of a device.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BatteryEvent {
    pub percent: u8,
    pub charging: bool,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone)]
pub struct DeviceEvent {
    pub device: crate::device::Device,
    pub kind: DeviceEventKind,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ImuEvent {
    pub timestamp: u32,
    pub accel: Vector3f32,
    pub gyro: Vector3f32,
    pub euler_angles: Vector3f32,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Pose {
    pub rotation: Matrix3f32,
    pub translation: Matrix3x1f32,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TrackingEvent {
    pub timestamp: u32,
    pub aimpoint: Vector2f32,
    /// The tracker, whatever its zero.
    pub pose: Pose,
    /// Where the zeroed sight line starts and points. Its −Z axis meets the screen at `aimpoint`.
    /// Equal to `pose` without a zero, or with an Odyssey Desktop that does not send it.
    ///
    /// Since: FFI SDK 0.1.3.
    pub aim_pose: Pose,
    pub distance: f32,
    pub screen_id: u32,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ImpactEvent {
    pub timestamp: u32,
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ScreenInfo {
    pub id: u8,
    pub bounds: [Vector2f32; 4],
}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone)]
pub enum DeviceEventKind {
    ImuEvent(ImuEvent),
    TrackingEvent(TrackingEvent),
    ImpactEvent(ImpactEvent),
    ZeroResult(bool),
    SaveZeroResult(bool),
    /// The device snapshot reflects a change in its state.
    ///
    /// Since: FFI SDK 0.1.2.
    StateChanged,
    /// Since: Unreleased.
    BatteryEvent(BatteryEvent),
}

impl From<common::events::ImuEvent> for ImuEvent {
    fn from(e: common::events::ImuEvent) -> Self {
        Self {
            timestamp: e.timestamp,
            accel: e.accel.into(),
            gyro: e.gyro.into(),
            euler_angles: e.euler_angles.into(),
        }
    }
}

impl From<common::events::Pose> for Pose {
    fn from(p: common::events::Pose) -> Self {
        Self {
            rotation: p.rotation.into(),
            translation: p.translation.into(),
        }
    }
}

impl From<Pose> for common::events::Pose {
    fn from(p: Pose) -> Self {
        Self {
            rotation: p.rotation.into(),
            translation: p.translation.into(),
        }
    }
}

impl From<common::events::TrackingEvent> for TrackingEvent {
    fn from(e: common::events::TrackingEvent) -> Self {
        Self {
            timestamp: e.timestamp,
            aimpoint: e.aimpoint.into(),
            pose: e.pose.into(),
            aim_pose: e.aim_pose.into(),
            distance: e.distance,
            screen_id: e.screen_id.into(),
        }
    }
}

impl TryFrom<TrackingEvent> for common::events::TrackingEvent {
    type Error = std::num::TryFromIntError;

    fn try_from(e: TrackingEvent) -> Result<Self, Self::Error> {
        Ok(Self {
            timestamp: e.timestamp,
            aimpoint: e.aimpoint.into(),
            pose: e.pose.into(),
            aim_pose: e.aim_pose.into(),
            distance: e.distance,
            screen_id: e.screen_id.try_into()?,
        })
    }
}

impl From<common::events::ImpactEvent> for ImpactEvent {
    fn from(e: common::events::ImpactEvent) -> Self {
        Self {
            timestamp: e.timestamp,
        }
    }
}

impl From<common::ScreenInfo> for ScreenInfo {
    fn from(s: common::ScreenInfo) -> Self {
        Self {
            id: s.id.into(),
            bounds: [
                s.bounds[0].into(),
                s.bounds[1].into(),
                s.bounds[2].into(),
                s.bounds[3].into(),
            ],
        }
    }
}

impl Event {
    /// The event for C. `None` for how a pairing ended, which only Odyssey Desktop 0.7.5 and older
    /// report.
    pub(crate) fn new(event: common::events::Event) -> Option<Self> {
        use common::events::{DeviceEvent as Reported, DeviceEventKind as Kind, Event as Hub};

        match event {
            Hub::DeviceEvent(Reported(device, kind)) => {
                let kind = match kind {
                    Kind::ImuEvent(event) => DeviceEventKind::ImuEvent(event.into()),
                    Kind::TrackingEvent(event) => DeviceEventKind::TrackingEvent(event.into()),
                    Kind::ImpactEvent(event) => DeviceEventKind::ImpactEvent(event.into()),
                    Kind::ZeroResult(done) => DeviceEventKind::ZeroResult(done),
                    Kind::SaveZeroResult(done) => DeviceEventKind::SaveZeroResult(done),
                    Kind::StateChanged => DeviceEventKind::StateChanged,
                    Kind::PairingResult { .. } => return None,
                    Kind::BatteryEvent(event) => DeviceEventKind::BatteryEvent(BatteryEvent {
                        percent: event.percent,
                        charging: event.charging,
                    }),
                };
                Some(Self::DeviceEvent(DeviceEvent {
                    device: device.into(),
                    kind,
                }))
            }
            Hub::DonglePairingResult { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_dont_hear_how_a_pairing_ended() {
        let event = common::events::Event::DonglePairingResult {
            dongle_id: "dongle".to_owned(),
            success: false,
            paired_address: [0; 6],
            paired_name: String::new(),
            error: "No tracker answered".to_owned(),
        };
        assert!(Event::new(event).is_none());
    }
}
