//! Pausing, restarting and consuming a unit's sensor streams.

use odyssey_protocol::v1::Capabilities;
use odyssey_usb::device::VmDevice;
use tokio::task::JoinError;
use tracing::{debug, info, warn};

use super::DeviceHandler;
use crate::device_tasks::sensor_streams::{DeviceStreamEvent, SensorStreams};
use crate::device_tasks::tracking::SolvedCalibration;

impl DeviceHandler {
    /// Stops the sensor streams ahead of a register or config round trip.
    ///
    /// The firmware's `obj_loop` holds the PAG mutex during `get_objects()`. If a register
    /// access arrives while that lock is held, `recv_loop` blocks for the whole call. So the
    /// streams are cleared first (`clear_all_streams` sends `DisableAll` and waits for the `Ack`,
    /// which guarantees the firmware has processed it before the register access reaches it).
    /// The streams of every link stop, so the reports don't come over another one meanwhile.
    ///
    /// Only the first access of a batch stops them. `run` starts them again once no access has
    /// arrived for a short while, instead of cycling around every individual access.
    pub(super) async fn pause_sensor_streams(&mut self, links: &[VmDevice], operation: &str) {
        let running = self.links.are_streaming();
        if running || self.stream_timers.is_paused() {
            self.stream_timers.pause();
        }
        if !running {
            return;
        }
        for link in self.links.iter_mut() {
            link.sensors.stop();
        }
        // A cable pulled mid-batch fails the DisableAll over USB. The reports come over the next
        // link then.
        for link in links {
            match link.clear_all_streams().await {
                Ok(()) => return,
                Err(e) => warn!(
                    "clear_all_streams failed before {operation} for {:02x?}: {e}",
                    self.device.uuid
                ),
            }
        }
    }

    /// The debounce after a batch of register accesses expired: the firmware's PAG mutex
    /// is free again, so restart the streams.
    pub(super) async fn on_streams_resume_due(&mut self) {
        self.stream_timers.end_pause();
        info!(
            "Register access batch done, restarting sensor streams for {:02x?}",
            self.device.uuid
        );
        self.start_stopped_streams().await;
    }

    /// Streams that are not running (e.g. a broken protocol, or none ever started) are
    /// retried on a fixed interval.
    pub(super) async fn on_streams_retry_due(&mut self) {
        info!("Retrying sensor streams for {:02x?}", self.device.uuid);
        self.start_stopped_streams().await;
        self.stream_timers.delay_retry();
    }

    /// Subscribes again on every attached link whose streams are not running, and reads the camera
    /// calibration if it is missing. The link in use goes first: it is the one the reports come
    /// over.
    async fn start_stopped_streams(&mut self) {
        if self.image_reboot_required {
            return;
        }
        self.start_streams_in_use().await;
        if !self.tracker.has_cameras()
            && let Some(link) = self.links.in_use().map(|link| link.device.clone())
        {
            self.read_cameras(&link).await;
        }
        let uuid = self.device.uuid;
        for link in self.links.iter_mut().skip(1) {
            if !link.sensors.is_running() {
                link.sensors = SensorStreams::start_when_polled(link.device.clone(), uuid);
            }
        }
    }

    /// Starts the streams of the link in use, unless they are running.
    pub(super) async fn start_streams_in_use(&mut self) {
        let uuid = self.device.uuid;
        if let Some(link) = self.links.iter_mut().next()
            && !link.sensors.is_running()
        {
            link.sensors = SensorStreams::start(&link.device, uuid).await;
        }
    }

    /// `None` means that every stream of a link ended.
    pub(super) async fn on_sensor_reports(&mut self, reports: Option<Vec<DeviceStreamEvent>>) {
        if let Some(reports) = reports {
            self.handle_reports(reports).await;
        } else {
            // The handler stays alive so the device stays listed and can still be
            // flashed over DFU. `run` notices when the cable's link closes.
            self.stream_timers.delay_retry();
        }
    }

    /// Processes the reports of one transfer.
    async fn handle_reports(&mut self, reports: Vec<DeviceStreamEvent>) {
        let has_frame = reports.iter().any(DeviceStreamEvent::is_frame);
        self.tracker
            .handle_reports(&self.device, reports, &self.context)
            .await;
        if has_frame {
            self.sync_screen_groups().await;
            self.screen_groups.verify(&self.tracker);
            self.send_marker_hint();
            if let Some(solve) = self.tracker.take_solve() {
                self.solving = Some(tokio::task::spawn_blocking(|| solve.run()));
            }
        }
    }

    pub(super) fn on_solved(&mut self, solved: Result<SolvedCalibration, JoinError>) {
        self.solving = None;
        match solved {
            Ok(solved) => self.tracker.solved(solved),
            Err(error) => warn!("Couldn't refine the calibration: {error}"),
        }
    }

    /// Sends the hint that is due without waiting for the tracker, because the reports would wait
    /// too. Only auto exposure uses hints.
    fn send_marker_hint(&mut self) {
        let Some(hint) = self.tracker.take_hint() else {
            return;
        };
        let Some(link) = self.links.in_use().map(|link| &link.device) else {
            return;
        };
        // Older firmware cannot decode the packet.
        let takes_hints = link
            .hello()
            .capabilities
            .contains(Capabilities::MARKER_HINT);
        if takes_hints
            && !self.screen_groups.exposure.is_auto_off()
            && let Err(error) = link.send_marker_hint(hint)
        {
            debug!("Dropped a marker hint: {error}");
        }
    }
}
