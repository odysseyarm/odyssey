//! A tracker that aims at a screen, and what must not hold up its aim.

use std::time::Duration;

use nalgebra::{Isometry3, Point2, Rotation3, Vector3};
use odyssey_common::ScreenId;
use odyssey_hub_common::config::ExposureMode;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use odyssey_protocol::MarkersReport;
use odyssey_protocol::v1::{CameraConfig, ConfigId, ConfigValue, GyroConfig, Request, UnitMsg};

use super::{
    ALL_CAPABILITIES, Calibrations, FakeLink, FakeUnit, Harness, IDENTITY, WireError, device,
    encode, hello, over_dongle, start_handler_with_screens,
};
use crate::device_tasks::messages::DeviceTaskMessage;
use crate::screen_group_store::ScreenGroupStore;

const FOCAL: f32 = 12_645.0;
const CENTER: [f32; 2] = [10_240.0, 7_680.0];

/// What a tracker with these cameras has stored.
pub(super) fn config(id: ConfigId) -> Result<odyssey_protocol::v1::Response, WireError> {
    let camera = CameraConfig {
        matrix: [FOCAL, 0.0, CENTER[0], 0.0, FOCAL, CENTER[1], 0.0, 0.0, 1.0],
        distortion: [0.0; 5],
    };
    let value = match id {
        ConfigId::ImpactThreshold => ConfigValue::ImpactThreshold(5),
        ConfigId::SuppressMs => ConfigValue::SuppressMs(100),
        ConfigId::Accel => ConfigValue::Accel(odyssey_protocol::AccelConfig::default().into()),
        ConfigId::Gyro => ConfigValue::Gyro(GyroConfig::default()),
        ConfigId::CameraNf => ConfigValue::CameraNf(camera),
        ConfigId::CameraWf => ConfigValue::CameraWf(camera),
        ConfigId::StereoIso => ConfigValue::StereoIso(Isometry3::<f32>::identity().into()),
        ConfigId::Unknown(_) => return Err(WireError::Unsupported),
    };
    Ok(odyssey_protocol::v1::Response::Config(value))
}

/// From the camera to the middle of the screen, in meters.
const DISTANCE: f32 = 2.0;

/// The markers of the simulator's screen as a camera sees them that stands to one side of it and
/// points at its middle.
fn frame(timestamp: u32, side_rad: f32, focal: f32) -> UnitMsg {
    let screen = odyssey_sim::synthetic_screen_calibration();
    let [width, height] = [screen.homography.m11, screen.homography.m22].map(f32::recip);
    let middle = Vector3::new(width / 2.0, height / 2.0, 0.0);
    let turn = Rotation3::from_axis_angle(&Vector3::y_axis(), side_rad);
    let camera_at = middle - turn * Vector3::new(0.0, 0.0, DISTANCE);
    let mut points = [Point2::origin(); 16];
    for (point, marker) in points.iter_mut().zip(screen.object_points) {
        let at = turn.inverse() * (marker.coords - camera_at);
        let [x, y] = [0, 1].map(|axis| focal * at[axis] / at.z + CENTER[axis]);
        *point = Point2::new(x.round() as u16, y.round() as u16);
    }
    UnitMsg::MarkersReport(MarkersReport { timestamp, points })
}

struct Aiming {
    harness: Harness,
    link: FakeLink,
    timestamp: u32,
    /// What the camera really has, whatever is stored.
    focal: f32,
}

impl Aiming {
    fn at_screen() -> Self {
        let unit = FakeUnit {
            cameras: true,
            presets: true,
            loses_hints: true,
            ..FakeUnit::default()
        };
        let link = FakeLink::spawn(unit, hello(ALL_CAPABILITIES, IDENTITY));
        let screen = (
            ScreenId::new(0),
            odyssey_sim::synthetic_screen_calibration(),
        );
        let harness = start_handler_with_screens(
            device(),
            over_dongle(link.device.clone()),
            Calibrations::from_iter([screen]),
            ScreenGroupStore::default(),
        );
        Self {
            harness,
            link,
            timestamp: 0,
            focal: FOCAL,
        }
    }

    /// Sends one frame. Returns the aim, or `None` if there is none within 10 ms.
    async fn aim_from(&mut self, side_rad: f32) -> Option<TrackingEvent> {
        self.timestamp += 10_000;
        let transfer = encode(&frame(self.timestamp, side_rad, self.focal));
        self.link
            .to_host
            .send(transfer)
            .await
            .expect("the link is open");
        tokio::time::sleep(Duration::from_millis(10)).await;
        let mut aim = None;
        while let Ok(event) = self.harness.events.try_recv() {
            if let Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::TrackingEvent(event))) = event
            {
                aim = Some(event);
            }
        }
        aim
    }
}

/// Reports wait for everything the handler waits for, so it can't wait for an answer to a hint. The
/// answer takes 30 ms over a dongle, and here it never comes.
#[tokio::test(start_paused = true)]
async fn the_aim_goes_on_without_an_answer_and_only_auto_exposure_gets_hints() {
    for (mode, wants_hints) in [(ExposureMode::Auto, true), (ExposureMode::Fixed, false)] {
        let mut tracker = Aiming::at_screen();
        let set = |reply| DeviceTaskMessage::SetExposureMode { mode, reply };
        let taken = tracker.harness.ask(set).await;
        taken.expect("it takes every exposure");
        tracker.link.requests();

        let mut aims = 0;
        for _ in 0..100 {
            aims += u32::from(tracker.aim_from(0.0).await.is_some());
        }
        // The streams start again after the change, which takes a tenth of a second.
        assert!(aims >= 80, "{aims} aims with {mode:?}");
        let sent = tracker.link.requests();
        let hints = sent.iter().any(|it| matches!(it, Request::MarkerHint(_)));
        assert_eq!(hints, wants_hints, "{mode:?}: {sent:?}");
    }
}

/// The solve runs on another thread, and the handler has to use what comes out.
#[tokio::test(start_paused = true)]
async fn a_walk_shows_that_the_stored_focal_length_is_wrong() {
    let mut tracker = Aiming::at_screen();
    tracker.focal *= 1.02;
    tracker.harness.barrier().await;
    let miss = |aim: Option<TrackingEvent>| (aim.expect("it aims").distance - DISTANCE).abs();
    let before = miss(tracker.aim_from(0.0).await);
    assert!(before > 0.03, "off by {before} m");
    for step in 0..150_u8 {
        tracker.aim_from(0.5 * (f32::from(step) * 0.1).sin()).await;
    }
    let mut after = before;
    for _ in 0..50 {
        after = miss(tracker.aim_from(0.0).await);
    }
    assert!(after < before / 5.0, "still off by {after} m");
}
