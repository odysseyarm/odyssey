//! Whether the selected tracker can zero right now, and what to do when it can't.

use gpui::App;
use odyssey_common::ScreenId;

use super::{TRACKING_MAX_AGE, ZeroView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    NoTracker,
    SelectTracker,
    Disconnected,
    NoAim,
    CheckingCalibration,
    /// `others`: another display is calibrated.
    NotCalibrated {
        others: bool,
    },
    GettingReady,
    DelayUnknown,
    /// The zero is changing. `ready`: the tracker sees the screen meanwhile.
    Working {
        ready: bool,
    },
    OtherScreen,
    NoMarkers,
    Ready,
}

impl Readiness {
    pub(super) fn is_ready(self) -> bool {
        matches!(self, Self::Ready | Self::Working { ready: true })
    }

    /// Whether a wrong zero can be why the tracker doesn't see the screen.
    pub(super) fn zero_may_be_the_cause(self) -> bool {
        matches!(self, Self::OtherScreen | Self::NoMarkers)
    }

    pub(super) fn message(self, zero_on_each_shot: bool) -> &'static str {
        match self {
            Self::NoTracker => "No trackers connected. Turn on a tracker or plug it in.",
            Self::SelectTracker => "Select a tracker above.",
            Self::Disconnected => {
                "The tracker isn't connected. Turn it on or plug it in, or select another tracker above."
            }
            Self::NoAim => {
                "This device isn't sending its aim. Make sure it's a tracker and it's turned on, or select another device above."
            }
            Self::CheckingCalibration => "Checking the screen calibration…",
            Self::NotCalibrated { others: false } => {
                "This display isn't calibrated yet. Go back to Setup and calibrate it."
            }
            Self::NotCalibrated { others: true } => {
                "This display isn't calibrated yet. Go back to Setup, then calibrate it or choose the display you calibrated."
            }
            Self::GettingReady => "Getting ready…",
            Self::DelayUnknown => "Couldn't read the shot delay. Select Reload shot delay below.",
            Self::Working { .. } => "Working…",
            Self::OtherScreen => {
                "The tracker is pointed at a different screen. Point it at this screen."
            }
            Self::NoMarkers => {
                "The tracker can't see this screen's markers yet. Make sure the markers are turned on, then point the tracker at the center of the target."
            }
            Self::Ready if zero_on_each_shot => {
                "Ready. Aim at the center of the target and fire. To zero without firing, press the Z key. If the Z key does nothing, click the target once, then try again."
            }
            Self::Ready => {
                "Ready. Aim at the center of the target and press the Z key. If nothing happens, click the target once, then try again."
            }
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
        if !controls.delay_loaded {
            return Readiness::DelayUnknown;
        }
        let sight = self.sight(uuid, screen, cx);
        if controls.state.pending.is_some() {
            return Readiness::Working {
                ready: sight.is_ready(),
            };
        }
        sight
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

#[cfg(all(test, feature = "ui-automation"))]
mod tests {
    use std::time::Instant;

    use gpui::TestAppContext;

    use super::super::device_state::Operation;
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
                check(zero, Readiness::DelayUnknown, cx);

                let controls = zero.controls[&uuid].clone();
                controls.update(cx, |controls, _| controls.settings_pending = true);
                check(zero, Readiness::GettingReady, cx);
                controls.update(cx, |controls, _| {
                    controls.settings_pending = false;
                    controls.delay_loaded = true;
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

                controls.update(cx, |controls, _| controls.state.begin(Operation::Apply));
                check(zero, Readiness::Working { ready: true }, cx);
                zero.tracking.clear();
                check(zero, Readiness::Working { ready: false }, cx);
            })
            .expect("test window open");
    }
}
