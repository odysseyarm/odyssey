use odyssey_hub_common as common;

use super::hardware_address::address_from_bytes;
use crate::{
    Device, DeviceEvent, DonglePairingResultEvent, Event, Matrix3x1, Matrix3x3, Pose, Vector2,
    Vector3, device_event, event,
};

impl From<common::events::Pose> for Pose {
    fn from(pose: common::events::Pose) -> Self {
        Self {
            rotation: Some(Matrix3x3::from(pose.rotation)),
            translation: Some(Matrix3x1::from(pose.translation)),
        }
    }
}

impl TryFrom<Pose> for common::events::Pose {
    type Error = ();

    fn try_from(pose: Pose) -> Result<Self, ()> {
        Ok(Self {
            rotation: pose.rotation.ok_or(())?.into(),
            translation: pose.translation.ok_or(())?.into(),
        })
    }
}

impl From<common::events::TrackingEvent> for device_event::TrackingEvent {
    fn from(e: common::events::TrackingEvent) -> Self {
        Self {
            timestamp: e.timestamp,
            aimpoint: Some(Vector2::from(e.aimpoint)),
            pose: Some(e.pose.into()),
            aim_pose: Some(e.aim_pose.into()),
            distance: e.distance,
            screen_id: e.screen_id.into(),
        }
    }
}

/// The error names the field that is missing.
impl TryFrom<device_event::TrackingEvent> for common::events::TrackingEvent {
    type Error = &'static str;

    fn try_from(event: device_event::TrackingEvent) -> Result<Self, Self::Error> {
        let pose = event.pose.ok_or("tracking_event.pose")?;
        let pose = common::events::Pose {
            rotation: pose.rotation.ok_or("tracking_event.pose.rotation")?.into(),
            translation: pose
                .translation
                .ok_or("tracking_event.pose.translation")?
                .into(),
        };
        Ok(Self {
            timestamp: event.timestamp,
            pose,
            // An older peer sends one pose for both.
            aim_pose: event
                .aim_pose
                .map_or(Ok(pose), TryInto::try_into)
                .map_err(|()| "tracking_event.aim_pose")?,
            aimpoint: event.aimpoint.ok_or("tracking_event.aimpoint")?.into(),
            distance: event.distance,
            screen_id: event
                .screen_id
                .try_into()
                .map_err(|_error| "tracking_event.screen_id")?,
        })
    }
}

impl From<common::events::Event> for Event {
    fn from(value: common::events::Event) -> Self {
        match value {
            common::events::Event::DeviceEvent(common::events::DeviceEvent(device, kind)) => {
                let device_pb: Device = device.into();
                let oneof = match kind {
                    common::events::DeviceEventKind::ImuEvent(e) => {
                        device_event::DeviceEventOneof::Imu(device_event::ImuEvent {
                            timestamp: e.timestamp,
                            acceleration: Some(Vector3::from(e.accel)),
                            angular_velocity: Some(Vector3::from(e.gyro)),
                            euler_angles: Some(Vector3::from(e.euler_angles)),
                        })
                    }
                    common::events::DeviceEventKind::TrackingEvent(e) => {
                        device_event::DeviceEventOneof::Tracking(e.into())
                    }
                    common::events::DeviceEventKind::ImpactEvent(e) => {
                        device_event::DeviceEventOneof::Impact(device_event::ImpactEvent {
                            timestamp: e.timestamp,
                        })
                    }
                    common::events::DeviceEventKind::ZeroResult(success) => {
                        device_event::DeviceEventOneof::ZeroResult(device_event::ZeroResultEvent {
                            success,
                        })
                    }
                    common::events::DeviceEventKind::SaveZeroResult(success) => {
                        device_event::DeviceEventOneof::SaveZeroResult(
                            device_event::SaveZeroResultEvent { success },
                        )
                    }
                    common::events::DeviceEventKind::StateChanged => {
                        device_event::DeviceEventOneof::CapabilitiesChanged(
                            device_event::CapabilitiesChangedEvent {},
                        )
                    }
                    common::events::DeviceEventKind::PairingResult {
                        success,
                        paired_address,
                        error,
                        paired_name,
                    } => device_event::DeviceEventOneof::PairingResult(
                        device_event::PairingResultEvent {
                            success,
                            paired_address: paired_address.to_vec(),
                            error,
                            paired_name,
                        },
                    ),
                    common::events::DeviceEventKind::BatteryEvent(e) => {
                        device_event::DeviceEventOneof::Battery(device_event::BatteryEvent {
                            percent: u32::from(e.percent),
                            charging: e.charging,
                        })
                    }
                };
                Self {
                    event_oneof: Some(event::EventOneof::Device(DeviceEvent {
                        device: Some(device_pb),
                        device_event_oneof: Some(oneof),
                    })),
                }
            }
            common::events::Event::DonglePairingResult {
                dongle_id,
                success,
                paired_address,
                error,
                paired_name,
            } => Self {
                event_oneof: Some(event::EventOneof::DonglePairingResult(
                    DonglePairingResultEvent {
                        dongle_id,
                        success,
                        paired_address: paired_address.to_vec(),
                        error,
                        paired_name,
                    },
                )),
            },
        }
    }
}

impl TryFrom<Event> for common::events::Event {
    type Error = ();

    fn try_from(event: Event) -> Result<Self, ()> {
        match event.event_oneof.ok_or(())? {
            event::EventOneof::DonglePairingResult(e) => Ok(Self::DonglePairingResult {
                dongle_id: e.dongle_id,
                success: e.success,
                paired_address: address_from_bytes(&e.paired_address)
                    .map_err(|_conversion_error| ())?,
                error: e.error,
                paired_name: e.paired_name,
            }),
            event::EventOneof::Device(d) => {
                let device = d
                    .device
                    .ok_or(())?
                    .try_into()
                    .map_err(|_conversion_error| ())?;
                let kind = match d.device_event_oneof.ok_or(())? {
                    device_event::DeviceEventOneof::Imu(e) => {
                        common::events::DeviceEventKind::ImuEvent(common::events::ImuEvent {
                            timestamp: e.timestamp,
                            accel: e.acceleration.ok_or(())?.into(),
                            gyro: e.angular_velocity.ok_or(())?.into(),
                            euler_angles: e.euler_angles.ok_or(())?.into(),
                        })
                    }
                    device_event::DeviceEventOneof::Tracking(e) => {
                        common::events::DeviceEventKind::TrackingEvent(
                            e.try_into().map_err(|_missing_field| ())?,
                        )
                    }
                    device_event::DeviceEventOneof::Impact(e) => {
                        common::events::DeviceEventKind::ImpactEvent(common::events::ImpactEvent {
                            timestamp: e.timestamp,
                        })
                    }
                    device_event::DeviceEventOneof::ZeroResult(e) => {
                        common::events::DeviceEventKind::ZeroResult(e.success)
                    }
                    device_event::DeviceEventOneof::SaveZeroResult(e) => {
                        common::events::DeviceEventKind::SaveZeroResult(e.success)
                    }
                    device_event::DeviceEventOneof::CapabilitiesChanged(_) => {
                        common::events::DeviceEventKind::StateChanged
                    }
                    #[expect(deprecated, reason = "a hub from before 0.7 can send it")]
                    device_event::DeviceEventOneof::Packet(_) => return Err(()),
                    device_event::DeviceEventOneof::PairingResult(e) => {
                        common::events::DeviceEventKind::PairingResult {
                            success: e.success,
                            paired_address: address_from_bytes(&e.paired_address)
                                .map_err(|_conversion_error| ())?,
                            error: e.error,
                            paired_name: e.paired_name,
                        }
                    }
                    device_event::DeviceEventOneof::Battery(e) => {
                        common::events::DeviceEventKind::BatteryEvent(
                            common::events::BatteryEvent {
                                percent: u8::try_from(e.percent).map_err(|_conversion_error| ())?,
                                charging: e.charging,
                            },
                        )
                    }
                };
                Ok(Self::DeviceEvent(common::events::DeviceEvent(device, kind)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire_event(kind: device_event::DeviceEventOneof) -> Event {
        Event {
            event_oneof: Some(event::EventOneof::Device(DeviceEvent {
                device: Some(Device {
                    uuid: vec![0; 6],
                    ..Device::default()
                }),
                device_event_oneof: Some(kind),
            })),
        }
    }

    #[test]
    fn incomplete_tracking_pose_is_an_error() {
        let event = wire_event(device_event::DeviceEventOneof::Tracking(
            device_event::TrackingEvent {
                aimpoint: Some(Vector2::default()),
                pose: Some(Pose {
                    rotation: Some(Matrix3x3::default()),
                    translation: None,
                }),
                ..device_event::TrackingEvent::default()
            },
        ));
        common::events::Event::try_from(event)
            .expect_err("missing pose translation must be rejected");
    }

    #[test]
    fn a_tracking_event_from_a_hub_without_aim_pose_uses_the_pose() {
        let at = |m11| {
            Some(Pose {
                rotation: Some(Matrix3x3::default()),
                translation: Some(Matrix3x1 {
                    m11,
                    ..Matrix3x1::default()
                }),
            })
        };
        for (aim_pose, expected) in [(None, 1.0), (at(2.0), 2.0)] {
            let event = wire_event(device_event::DeviceEventOneof::Tracking(
                device_event::TrackingEvent {
                    aimpoint: Some(Vector2::default()),
                    pose: at(1.0),
                    aim_pose,
                    ..device_event::TrackingEvent::default()
                },
            ));
            let Ok(common::events::Event::DeviceEvent(common::events::DeviceEvent(
                _,
                common::events::DeviceEventKind::TrackingEvent(event),
            ))) = event.try_into()
            else {
                panic!("a complete tracking event must convert");
            };
            assert_eq!(
                [event.pose.translation.x, event.aim_pose.translation.x],
                [1.0, expected]
            );
        }
    }

    #[test]
    fn incomplete_imu_event_is_an_error() {
        let event = wire_event(device_event::DeviceEventOneof::Imu(
            device_event::ImuEvent {
                acceleration: Some(Vector3::default()),
                angular_velocity: None,
                euler_angles: Some(Vector3::default()),
                ..device_event::ImuEvent::default()
            },
        ));
        common::events::Event::try_from(event)
            .expect_err("missing angular velocity must be rejected");
    }
}
