use odyssey_hub_common as common;

use crate::funny::{Matrix3f32, Matrix3x1f32, Vector2f32, Vector3f32};

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone)]
pub enum Event {
    DeviceEvent(DeviceEvent),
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
#[derive(Debug, Clone, Copy)]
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

/// Events not represented by this ABI are skipped, never relabeled as another
/// event kind. In particular, dongle pairing notifications are not device events.
impl TryFrom<common::events::Event> for Event {
    type Error = ();

    fn try_from(event: common::events::Event) -> Result<Self, Self::Error> {
        match event {
            common::events::Event::DeviceEvent(common::events::DeviceEvent(device, kind)) => {
                let kind = match kind {
                    common::events::DeviceEventKind::ImuEvent(e) => {
                        DeviceEventKind::ImuEvent(e.into())
                    }
                    common::events::DeviceEventKind::TrackingEvent(e) => {
                        DeviceEventKind::TrackingEvent(e.into())
                    }
                    common::events::DeviceEventKind::ImpactEvent(e) => {
                        DeviceEventKind::ImpactEvent(e.into())
                    }
                    common::events::DeviceEventKind::ZeroResult(b) => {
                        DeviceEventKind::ZeroResult(b)
                    }
                    common::events::DeviceEventKind::SaveZeroResult(b) => {
                        DeviceEventKind::SaveZeroResult(b)
                    }
                    common::events::DeviceEventKind::StateChanged => DeviceEventKind::StateChanged,
                    common::events::DeviceEventKind::PairingResult { .. }
                    | common::events::DeviceEventKind::BatteryEvent(_) => return Err(()),
                };
                Ok(Self::DeviceEvent(DeviceEvent {
                    device: device.into(),
                    kind,
                }))
            }
            common::events::Event::DonglePairingResult { .. } => Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrepresented_dongle_events_are_rejected_without_panicking() {
        let event = common::events::Event::DonglePairingResult {
            dongle_id: "dongle".to_string(),
            success: true,
            paired_address: [1, 2, 3, 4, 5, 6],
            paired_name: "device".to_string(),
            error: String::new(),
        };
        Event::try_from(event).expect_err("dongle pairing results have no native event");
    }
}
