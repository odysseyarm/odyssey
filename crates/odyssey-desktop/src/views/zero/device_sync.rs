//! Keeps the zero window in step with the hub and the workspace: controls for each connected
//! tracker, the selected tracker, and whether it is ready.

use gpui::{App, AppContext as _, Context, Window};
use odyssey_common::ScreenId;

use super::ZeroView;
use super::device_controls::DeviceControls;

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
        for known in &mut self.known {
            if let Some(device) = devices.iter().find(|device| device.uuid == known.uuid) {
                known.clone_from(device);
            }
        }
        for device in devices.iter().filter(|device| device.events_connected) {
            if self.known.iter().all(|known| known.uuid != device.uuid) {
                self.known.push(device.clone());
            }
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
        self.selected_device = self.workspace.read(cx).selected_device;
    }

    /// The screen that this display shows, if trackers can find it by a saved calibration.
    pub(super) fn usable_screen(&self, cx: &App) -> Option<ScreenId> {
        let workspace = self.workspace.read(cx);
        workspace
            .calibrations
            .get(&self.monitor)
            .copied()
            .filter(|id| {
                !workspace.calibration_loading
                    && id.is_tracked()
                    && workspace.saved_calibration_ids.contains(id)
            })
    }

    pub(super) fn refresh_readiness(&mut self, cx: &mut Context<Self>) {
        let screen_id = self.usable_screen(cx);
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
        let ready_tracker = self
            .selected_device
            .filter(|_| self.readiness(cx).is_ready());
        for (&uuid, controls) in &self.controls {
            let ready = ready_tracker == Some(uuid);
            if ready != controls.read(cx).ready {
                controls.update(cx, |controls, cx| {
                    controls.ready = ready;
                    cx.notify();
                });
                cx.notify();
            }
        }
    }
}
