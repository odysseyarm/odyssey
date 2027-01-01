//! Whether the selected tracker can zero right now, and what to do when it can't.

use gpui::App;
use odyssey_common::ScreenId;
use odyssey_hub_common::device::Availability;

use super::device_state::ZeroingShots;
use super::{TRACKING_MAX_AGE, ZeroView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    NoTracker,
    SelectTracker,
    Disconnected,
    NoAim,
    Unsupported,
    CheckingCalibration,
    /// `others`: another display is calibrated.
    NotCalibrated {
        others: bool,
    },
    GettingReady,
    LookbackUnknown,
    OtherScreen,
    NoMarkers,
    Ready,
}

impl Readiness {
    /// Every value, for the space that the message takes.
    pub(super) const ALL: [Self; 13] = [
        Self::NoTracker,
        Self::SelectTracker,
        Self::Disconnected,
        Self::NoAim,
        Self::Unsupported,
        Self::CheckingCalibration,
        Self::NotCalibrated { others: false },
        Self::NotCalibrated { others: true },
        Self::GettingReady,
        Self::LookbackUnknown,
        Self::OtherScreen,
        Self::NoMarkers,
        Self::Ready,
    ];

    pub(super) fn is_ready(self) -> bool {
        self == Self::Ready
    }

    /// What is the case, and what to do about it.
    pub(super) fn message(self, shots: ZeroingShots) -> (&'static str, &'static str) {
        match self {
            Self::NoTracker => ("No tracker connected", "Turn on a tracker or plug it in."),
            Self::SelectTracker => ("Choose a tracker", "Select one of the trackers above."),
            Self::Disconnected => ("The tracker isn't connected", "Turn it on or plug it in."),
            Self::NoAim => (
                "This device doesn't send its aim",
                "Make sure it's a tracker and it's turned on, or select another one above.",
            ),
            Self::Unsupported => (
                "This tracker can't be zeroed",
                "Select another one above, or check for updates in Devices.",
            ),
            Self::CheckingCalibration => ("Checking the screen calibration…", ""),
            Self::NotCalibrated { others: false } => (
                "This display isn't calibrated yet",
                "Go back to Home and calibrate it.",
            ),
            Self::NotCalibrated { others: true } => (
                "This display isn't calibrated yet",
                "Go back to Home, then calibrate it or choose the display you calibrated.",
            ),
            Self::GettingReady => ("Getting ready…", ""),
            Self::LookbackUnknown => (
                "Couldn't read the shot lookback",
                "Select Reload shot lookback at the end of this panel.",
            ),
            // A wrong zero can be why the tracker doesn't find the screen.
            Self::OtherScreen => (
                "The tracker points at another screen",
                "Point it at this one. If it already does, select Remove zero.",
            ),
            Self::NoMarkers => (
                "The tracker can't see this screen",
                "Turn on the markers and point it at the target. If it already does, select Remove zero.",
            ),
            Self::Ready => (
                "Ready",
                match shots {
                    ZeroingShots::None => "Aim at the center of the target.",
                    ZeroingShots::Next => "Shoot the center once.",
                    ZeroingShots::Every => "Shoot the center. Every shot zeroes again.",
                },
            ),
        }
    }
}

impl ZeroView {
    pub(super) fn readiness(&self, cx: &App) -> Readiness {
        let Some(uuid) = self.selected_device else {
            return if self.devices.iter().any(|device| device.events_connected) {
                Readiness::SelectTracker
            } else {
                Readiness::NoTracker
            };
        };
        let Some(device) = self.devices.iter().find(|device| device.uuid == uuid) else {
            return Readiness::Disconnected;
        };
        if !device.events_connected {
            return Readiness::NoAim;
        }
        if device.availability.alignment == Availability::Unavailable {
            return Readiness::Unsupported;
        }
        let workspace = self.workspace.read(cx);
        if workspace.calibration_loading {
            return Readiness::CheckingCalibration;
        }
        let Some(&screen) = workspace.calibrations.get(&self.monitor) else {
            return Readiness::NotCalibrated {
                others: !workspace.saved_calibration_ids.is_empty(),
            };
        };
        let Some(controls) = self.controls.get(&uuid).map(|controls| controls.read(cx)) else {
            return Readiness::GettingReady;
        };
        if controls.settings_pending {
            return Readiness::GettingReady;
        }
        if !controls.lookback_loaded {
            return Readiness::LookbackUnknown;
        }
        self.sight(uuid, screen, cx)
    }

    /// Whether tracker `uuid` sees `screen`: `Ready`, `OtherScreen` or `NoMarkers`.
    fn sight(&self, uuid: [u8; 6], screen: ScreenId, cx: &App) -> Readiness {
        let Some((event, _)) = self
            .tracking
            .get(&uuid)
            .filter(|(_, received)| received.elapsed() <= TRACKING_MAX_AGE)
        else {
            return Readiness::NoMarkers;
        };
        if event.screen_id != screen {
            return Readiness::OtherScreen;
        }
        let finite = event.aimpoint.iter().all(|value| value.is_finite())
            && event.pose.rotation.iter().all(|value| value.is_finite())
            && event.pose.translation.iter().all(|value| value.is_finite());
        if finite && self.usable_screen(cx) == Some(screen) {
            Readiness::Ready
        } else {
            Readiness::NoMarkers
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use gpui::TestAppContext;

    use super::super::history::tests::event_at;
    use super::*;
    use crate::workspace::WorkspaceHandle;

    #[gpui::test]
    fn the_first_thing_that_is_missing_is_the_one_named(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let uuid = [7; 6];
        let window = cx.add_window(|window, cx| {
            let monitor = cx.primary_display().expect("the test display").id();
            ZeroView::new(monitor, window, cx)
        });
        window
            .update(cx, |zero, window, cx| {
                let workspace = cx.global::<WorkspaceHandle>().0.clone();
                let check = |zero: &mut ZeroView, expected, cx: &mut gpui::Context<ZeroView>| {
                    assert_eq!(zero.readiness(cx), expected);
                    zero.refresh_readiness(cx);
                    let ready = zero
                        .controls
                        .get(&uuid)
                        .is_some_and(|controls| controls.read(cx).ready);
                    assert_eq!(ready, expected.is_ready(), "{expected:?}");
                };
                check(zero, Readiness::NoTracker, cx);

                let hub = zero.hub.clone();
                hub.update(cx, |hub, _| {
                    hub.devices = vec![crate::test_app::tracker(uuid)];
                });
                zero.sync_devices(window, cx);
                check(zero, Readiness::SelectTracker, cx);

                zero.selected_device = Some([8; 6]);
                check(zero, Readiness::Disconnected, cx);

                zero.selected_device = Some(uuid);
                workspace.update(cx, |workspace, _| workspace.calibration_loading = true);
                check(zero, Readiness::CheckingCalibration, cx);
                workspace.update(cx, |workspace, _| {
                    workspace.calibration_loading = false;
                    workspace.saved_calibration_ids = vec![ScreenId::new(3)];
                });
                check(zero, Readiness::NotCalibrated { others: true }, cx);
                workspace.update(cx, |workspace, _| {
                    workspace
                        .calibrations
                        .insert(zero.monitor, ScreenId::new(3));
                });
                check(zero, Readiness::LookbackUnknown, cx);

                let controls = zero.controls[&uuid].clone();
                controls.update(cx, |controls, _| controls.settings_pending = true);
                check(zero, Readiness::GettingReady, cx);
                controls.update(cx, |controls, _| {
                    controls.settings_pending = false;
                    controls.lookback_loaded = true;
                });
                check(zero, Readiness::NoMarkers, cx);

                let mut event = event_at(1);
                zero.tracking.insert(uuid, (event, Instant::now()));
                check(zero, Readiness::OtherScreen, cx);
                event.screen_id = ScreenId::new(3);
                event.aimpoint.x = f32::NAN;
                zero.tracking.insert(uuid, (event, Instant::now()));
                check(zero, Readiness::NoMarkers, cx);
                event.aimpoint.x = 0.5;
                zero.tracking.insert(uuid, (event, Instant::now()));
                check(zero, Readiness::Ready, cx);
            })
            .expect("test window open");
    }
}
