use std::ffi::c_char;

use odyssey_hub_common as common;

use crate::funny::{Matrix3f32, Matrix3x1f32, Vector2f32, Vector3f32};
use crate::text::Texts;

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, Clone)]
#[expect(
    clippy::large_enum_variant,
    reason = "C gets one by pointer, and a box has no layout that C knows"
)]
pub enum Event {
    DeviceEvent(DeviceEvent),
    /// A dongle finished pairing with a device.
    ///
    /// Since: Unreleased.
    DonglePairingResult(DonglePairingResult),
}

/// How pairing a device with a dongle ended.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DonglePairingResult {
    pub dongle_id: *const c_char,
    pub result: PairingResult,
}

/// How pairing a device ended. The texts are lent until the callback returns.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PairingResult {
    pub success: bool,
    /// All zero unless it worked.
    pub paired_address: [u8; 6],
    /// Empty unless it worked.
    pub paired_name: *const c_char,
    /// Why it failed, for people. Empty if it worked.
    pub error: *const c_char,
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
    PairingResult(PairingResult),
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
    /// The texts of the event are in `texts`.
    pub(crate) fn new(event: common::events::Event, texts: &mut Texts) -> Self {
        use common::events::{DeviceEvent as Reported, DeviceEventKind as Kind, Event as Hub};

        let mut pairing = |success, paired_address, paired_name, error| PairingResult {
            success,
            paired_address,
            paired_name: texts.lend(paired_name),
            error: texts.lend(error),
        };
        match event {
            Hub::DeviceEvent(Reported(device, kind)) => {
                let kind = match kind {
                    Kind::ImuEvent(event) => DeviceEventKind::ImuEvent(event.into()),
                    Kind::TrackingEvent(event) => DeviceEventKind::TrackingEvent(event.into()),
                    Kind::ImpactEvent(event) => DeviceEventKind::ImpactEvent(event.into()),
                    Kind::ZeroResult(done) => DeviceEventKind::ZeroResult(done),
                    Kind::SaveZeroResult(done) => DeviceEventKind::SaveZeroResult(done),
                    Kind::StateChanged => DeviceEventKind::StateChanged,
                    Kind::PairingResult {
                        success,
                        paired_address,
                        paired_name,
                        error,
                    } => DeviceEventKind::PairingResult(pairing(
                        success,
                        paired_address,
                        paired_name,
                        error,
                    )),
                    Kind::BatteryEvent(event) => DeviceEventKind::BatteryEvent(BatteryEvent {
                        percent: event.percent,
                        charging: event.charging,
                    }),
                };
                Self::DeviceEvent(DeviceEvent {
                    device: device.into(),
                    kind,
                })
            }
            Hub::DonglePairingResult {
                dongle_id,
                success,
                paired_address,
                paired_name,
                error,
            } => {
                let result = pairing(success, paired_address, paired_name, error);
                Self::DonglePairingResult(DonglePairingResult {
                    dongle_id: texts.lend(dongle_id),
                    result,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;

    #[test]
    fn a_pairing_lends_its_texts() {
        let event = common::events::Event::DonglePairingResult {
            dongle_id: "dongle".to_owned(),
            success: false,
            paired_address: [0; 6],
            paired_name: String::new(),
            // A C string would end at the NUL.
            error: "No tracker\0 answered".to_owned(),
        };
        let mut texts = Texts::default();
        let Event::DonglePairingResult(pairing) = Event::new(event, &mut texts) else {
            panic!("the event keeps its kind");
        };
        // SAFETY: `texts` holds the text.
        let text = |text| unsafe { CStr::from_ptr(text) }.to_str();
        assert_eq!(text(pairing.dongle_id), Ok("dongle"));
        assert_eq!(text(pairing.result.paired_name), Ok(""));
        assert_eq!(text(pairing.result.error), Ok("No tracker answered"));
        assert!(!pairing.result.success);
    }
}
