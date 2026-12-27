//! Keeps the zero window in step with the hub and the workspace: controls for each connected
//! tracker, the selected tracker, and the readiness message.

use gpui::{App, AppContext as _, Context, Window};

use super::device_controls::DeviceControls;
use super::{TRACKING_MAX_AGE, ZeroView};

const DIFFERENT_SCREEN: &str =
    "The tracker is pointed at a different screen. Point it at this screen.";
const NO_MARKERS: &str = "The tracker can't see this screen's markers yet. Make sure the markers are turned on, then point the tracker at the center of the target.";

impl ZeroView {
    pub(super) fn sync_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let devices = self.hub.read(cx).devices.clone();
        for controls in self.controls.values() {
            let device = devices
                .iter()
                .find(|device| device.uuid == controls.read(cx).device.uuid)
                .cloned();
            controls.update(cx, |controls, cx| controls.sync_connection(device, cx));
        }
        for device in devices.iter().filter(|device| device.events_connected) {
            if self.controls.contains_key(&device.uuid) {
                continue;
            }
            let hub = self.hub.clone();
            let controls = cx.new(|cx| DeviceControls::new(device.clone(), hub, window, cx));
            self.control_changes
                .push(cx.observe(&controls, |zero, _, cx| {
                    zero.refresh_readiness(cx);
                    cx.notify();
                }));
            self.controls.insert(device.uuid, controls);
        }
        self.history.retain(|uuid, _| {
            devices
                .iter()
                .any(|device| device.uuid == *uuid && device.events_connected)
        });
        self.tracking.retain(|uuid, _| {
            devices
                .iter()
                .any(|device| device.uuid == *uuid && device.events_connected)
        });
        self.devices = devices;
        self.sync_selection(cx);
        self.refresh_readiness(cx);
        cx.notify();
    }

    pub(super) fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.workspace.read(cx).selected_device;
        if self.selected_device != selected {
            if let Some(controls) = self
                .selected_device
                .and_then(|uuid| self.controls.get(&uuid))
            {
                controls.update(cx, |controls, cx| {
                    controls
                        .state
                        .cancel("You switched trackers. Stopped waiting for a shot.");
                    cx.notify();
                });
            }
            self.selected_device = selected;
        }
    }

    pub(super) fn refresh_readiness(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        let screen_id = workspace
            .calibrations
            .get(&self.monitor)
            .copied()
            .filter(|id| {
                !workspace.calibration_loading
                    && *id <= odyssey_common::MAX_SCREEN_ID
                    && workspace.saved_calibration_ids.contains(id)
            });
        let screen_changed = self.tracking_screen.send_if_modified(|current| {
            if *current == screen_id {
                return false;
            }
            *current = screen_id;
            true
        });
        if screen_changed {
            self.history.clear();
            self.tracking.clear();
        }
        for (&uuid, controls) in &self.controls {
            let controls_state = controls.read(cx);
            let ready = self.selected_device == Some(uuid)
                && controls_state.connected
                && controls_state.device.events_connected
                && controls_state.delay_loaded
                && !controls_state.settings_pending
                && self.tracking.get(&uuid).is_some_and(|(event, received)| {
                    received.elapsed() <= TRACKING_MAX_AGE
                        && screen_id.is_some_and(|screen| u32::from(screen) == event.screen_id)
                        && event.aimpoint.iter().all(|value| value.is_finite())
                        && event.pose.rotation.iter().all(|value| value.is_finite())
                        && event.pose.translation.iter().all(|value| value.is_finite())
                });
            if ready != controls_state.ready {
                controls.update(cx, |controls, cx| {
                    controls.ready = ready;
                    if !ready {
                        controls.state.cancel(
                            "The tracker lost sight of the screen. Stopped waiting for a shot.",
                        );
                    }
                    cx.notify();
                });
                cx.notify();
            }
        }
    }

    /// Readiness messages where a stale zero is a plausible cause.
    pub(super) fn zero_may_be_the_cause(message: &str) -> bool {
        message == DIFFERENT_SCREEN || message == NO_MARKERS
    }

    pub(super) fn readiness_message(&self, cx: &App) -> &'static str {
        let Some(uuid) = self.selected_device else {
            return if self.devices.iter().any(|device| device.events_connected) {
                "Select a tracker above."
            } else {
                "No trackers connected. Turn on a tracker or plug it in."
            };
        };
        let Some(device) = self.devices.iter().find(|device| device.uuid == uuid) else {
            return "The tracker isn't connected. Turn it on or plug it in, or select another tracker above.";
        };
        if !device.events_connected {
            return "This device isn't sending its aim. Make sure it's a tracker and it's turned on, or select another device above.";
        }
        let workspace = self.workspace.read(cx);
        if workspace.calibration_loading {
            return "Checking the screen calibration…";
        }
        let Some(screen) = workspace.calibrations.get(&self.monitor) else {
            return if workspace.saved_calibration_ids.is_empty() {
                "This display isn't calibrated yet. Go back to Setup and calibrate it."
            } else {
                "This display isn't calibrated yet. Go back to Setup, then calibrate it or choose the display you calibrated."
            };
        };
        if let Some(controls) = self.controls.get(&uuid) {
            let controls = controls.read(cx);
            if controls.settings_pending {
                return "Getting ready…";
            }
            if !controls.delay_loaded {
                return "Couldn't read the shot delay. Select Reload shot delay below.";
            }
            if controls.state.pending.is_some() {
                return "Working…";
            }
            if controls.ready {
                return if self.zero_on_each_shot {
                    "Ready. Aim at the center of the target and fire. To zero without firing, press the Z key. If the Z key does nothing, click the target once, then try again."
                } else {
                    "Ready. Aim at the center of the target and press the Z key. If nothing happens, click the target once, then try again."
                };
            }
        }
        if self.tracking.get(&uuid).is_some_and(|(event, received)| {
            received.elapsed() <= TRACKING_MAX_AGE && event.screen_id != u32::from(*screen)
        }) {
            DIFFERENT_SCREEN
        } else {
            NO_MARKERS
        }
    }
}
