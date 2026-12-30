//! The per-unit handler task: it owns a unit's links, serves its commands and turns its
//! reports into events.
//!
//! The submodules split the work: which links there are (`links`), attaching and detaching them
//! (`connection_changes`),
//! commands that act on the unit (`commands`), the sensor streams (`sensor_control`),
//! zeroing (`zero_offset`), the unit's screens and exposure (`screen_groups`, with its rules in
//! `odyssey-tracker-exposure`), and image capture (`images`).

mod auto_exposure;
mod commands;
mod connection_changes;
mod images;
mod links;
pub(super) use links::{Link, Links, Owner, Radio};
mod screen_groups;
pub(crate) use screen_groups::check_exposure;
mod sensor_control;
#[cfg(all(test, feature = "sim"))]
mod tests;
mod zero_offset;

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use futures::stream::{Fuse, StreamExt as _};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::DeviceEventKind;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_usb::device::{GeneralSettings, VmDevice};
use tokio::sync::mpsc;
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;
use tokio_stream::wrappers::{ReceiverStream, WatchStream};
use tracing::{Instrument as _, debug, info, warn};

use super::context::DeviceTaskContext;
use super::messages::{DeviceTaskMessage, ImageConflict, Message, TaskError};
use super::sensor_streams::{SensorStreams, StreamRestartTimers};
use super::tracking::{DeviceTracker, SolvedCalibration};
use crate::log_spans;

/// Default budget for one request/response round trip to a unit.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Budget for calls that make the unit touch flash or radio, which answer slowly.
const SLOW_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Everything a handler needs to start.
pub(super) struct DeviceHandlerInit {
    pub(super) links: Links,
    pub(super) device: Device,
    pub(super) control_rx: mpsc::Receiver<DeviceTaskMessage>,
    pub(super) context: DeviceTaskContext,
    /// Lets the handler start work that reports back to itself without keeping its own
    /// channel open after every other owner has dropped theirs.
    pub(super) self_tx: mpsc::WeakSender<DeviceTaskMessage>,
    /// Shared with the handler's [`RunningHandler`](super::device_handles::RunningHandler).
    pub(super) cable_in_use: Arc<AtomicBool>,
}

/// Per-device handler: receives packets from the link, processes control messages and emits
/// events.
///
/// The task ends when the unit has no connection left that it can serve, and reports
/// that to the server with a final [`Message::Disconnect`].
pub(super) struct DeviceHandler {
    context: DeviceTaskContext,
    device: Device,
    links: Links,
    self_tx: mpsc::WeakSender<DeviceTaskMessage>,
    cable_in_use: Arc<AtomicBool>,
    tracker: DeviceTracker,
    /// A solve of the tracker's calibration, on another thread.
    solving: Option<JoinHandle<SolvedCalibration>>,
    screen_groups: screen_groups::ScreenGroups,
    stream_timers: StreamRestartTimers,
    image_session: Option<images::ImageSession>,
    image_reboot_required: bool,
    /// Fires when anyone changes the screen groups.
    screen_groups_stream: Fuse<WatchStream<Arc<odyssey_hub_common::config::ScreenGroups>>>,
    control_stream: Fuse<ReceiverStream<DeviceTaskMessage>>,
}

impl DeviceHandler {
    /// Runs a handler for `init` on its own task. The task is owned by the caller, which
    /// watches for it finishing (see [`DeviceHandles`](super::device_handles::DeviceHandles)).
    pub(super) fn spawn(init: DeviceHandlerInit) -> JoinHandle<()> {
        let span = log_spans::device(init.device.uuid);
        tokio::spawn(async move { Box::pin(Self::start(init).await.run()).await }.instrument(span))
    }

    /// Reads the unit's config and starts its sensor streams. That can take seconds, so it
    /// runs inside the spawned task instead of in the caller.
    async fn start(init: DeviceHandlerInit) -> Self {
        let DeviceHandlerInit {
            mut links,
            device,
            control_rx,
            context,
            self_tx,
            cable_in_use,
        } = init;
        let uuid = device.uuid;
        info!("Starting device handler for device UUID {uuid:02x?}");

        let in_use = links.in_use().map(|link| link.device.clone());
        let general_settings = match &in_use {
            Some(link) => read_settings(link, uuid).await,
            None => None,
        };

        info!("Setting up camera models for device {uuid:02x?}");
        if general_settings.is_none() {
            info!("Device {uuid:02x?} starts without its camera models");
        }
        let mut tracker = DeviceTracker::new(general_settings.as_ref());
        let mut screen_groups = screen_groups::ScreenGroups::new(
            uuid,
            context.screen_groups.current(),
            context.screen_calibrations.load(),
        );
        screen_groups
            .restore(in_use.as_ref(), &mut tracker, &context.screen_groups)
            .await;
        let basis = context.zero_bases.lock().await.remove(&uuid);
        if let Some(basis) = basis {
            tracker.put_back_zero(basis);
        }

        for (index, link) in links.iter_mut().enumerate() {
            link.sensors = if index == 0 {
                SensorStreams::start(&link.device, uuid).await
            } else {
                SensorStreams::start_when_polled(link.device.clone(), uuid)
            };
        }
        // Without sensor streams the device stays connected for control (DFU, etc.), and the retry
        // timer keeps looking for events.
        info!("Device {uuid:02x?} streams: {}", links.are_streaming());

        let screen_groups_stream =
            WatchStream::from_changes(context.screen_groups.subscribe()).fuse();
        Self {
            context,
            device,
            links,
            self_tx,
            cable_in_use,
            tracker,
            solving: None,
            screen_groups,
            stream_timers: StreamRestartTimers::new(),
            image_session: None,
            image_reboot_required: false,
            screen_groups_stream,
            control_stream: ReceiverStream::new(control_rx).fuse(),
        }
    }

    async fn run(mut self) {
        info!(
            "Device handler task entering main loop for {:02x?}",
            self.device.uuid
        );

        loop {
            let resume_at = self.stream_timers.resume_at();
            let exposure_retry_at = self.exposure_retry_at();
            let cable = self.links.cable().map(|link| link.device.clone());
            tokio::select! {
                biased;
                maybe_message = self.control_stream.next() => {
                    let Some(message) = maybe_message else {
                        info!("Control channel closed for {:02x?}", self.device.uuid);
                        break;
                    };
                    if message.is_bulk() {
                        debug!("Received {message:?} for {:02x?}", self.device.uuid);
                    } else {
                        info!("Received {message:?} for {:02x?}", self.device.uuid);
                    }
                    if self.on_control_message(message).await.is_break() {
                        break;
                    }
                }
                () = closed(cable.as_ref()), if cable.is_some() => {
                    // The scan tells only about a unit that is unplugged. This one is still
                    // there, and the next scan opens a new link to it.
                    warn!("The USB link to {:02x?} closed", self.device.uuid);
                    let gone = DeviceTaskMessage::RemoveCable;
                    if self.on_control_message(gone).await.is_break() {
                        break;
                    }
                }
                image_event = images::next_image_event(&mut self.image_session),
                    if self.image_session.is_some() =>
                {
                    self.on_image_event(image_event).await;
                }
                Some(_) = self.screen_groups_stream.next() => {
                    self.sync_screen_groups().await;
                }
                () = due(exposure_retry_at), if exposure_retry_at.is_some() => {
                    self.sync_screen_groups().await;
                }
                () = due(resume_at), if resume_at.is_some() && !self.image_reboot_required => {
                    self.on_streams_resume_due().await;
                }
                () = &mut self.stream_timers.retry_sleep,
                    if !self.stream_timers.is_paused() && self.has_unusable_reports() =>
                {
                    self.on_streams_retry_due().await;
                }
                solved = finished(&mut self.solving), if self.solving.is_some() => {
                    self.on_solved(solved);
                }
                reports = self.links.next_transfer(), if self.links.are_streaming() => {
                    self.on_sensor_reports(reports).await;
                }
                else => {
                    warn!(
                        "select! else branch fired for {:02x?} — all branches disabled, breaking loop",
                        self.device.uuid
                    );
                    break;
                }
            }
        }

        self.stop_image_session(Some(tonic::Status::unavailable("device disconnected")))
            .await;

        self.context
            .zero_bases
            .lock()
            .await
            .insert(self.device.uuid, self.tracker.take_zero());
        info!(
            "Device handler task ending for {:02x?}, sending disconnect",
            self.device.uuid
        );
        self.links.describe(&mut self.device);
        self.context
            .send_message(Message::Disconnect(self.device))
            .await;
    }

    /// Dispatches one control message. `Break` ends the handler task.
    async fn on_control_message(&mut self, message: DeviceTaskMessage) -> ControlFlow<()> {
        // Sensor operations and link replacement must never race the image session's
        // ownership of the camera mode. Capture ends before the control path below pauses
        // streams, changes transport or replaces an endpoint.
        let conflict = message.image_conflict();
        if conflict != ImageConflict::None && self.image_session.is_some() {
            self.stop_image_session(Some(tonic::Status::aborted(
                "image session ended for device control or transport change",
            )))
            .await;
        }
        if conflict == ImageConflict::NeedsSettings && self.image_reboot_required {
            message.refuse_settings("Legacy image mode requires reboot/power-cycle and reconnect before sensor settings can be accessed.");
            return ControlFlow::Continue(());
        }
        match message {
            DeviceTaskMessage::Reboot { reply } => {
                self.stop_image_session(None).await;
                let result = match self.links.control().map(|link| link.device.clone()) {
                    Some(device) => tokio::time::timeout(CALL_TIMEOUT, device.reboot()).await
                        .map_err(|error| format!("Device reboot acknowledgement timed out: {error}; power-cycle and reconnect if it does not return.").into())
                        .and_then(|result| Ok(result?)),
                    None => Err(TaskError::not_connected("No USB control endpoint; power-cycle the device and reconnect.")),
                };
                let accepted = result.is_ok();
                let _ = reply.send(result);
                if accepted {
                    return ControlFlow::Break(());
                }
            }
            DeviceTaskMessage::StartImages {
                config,
                renewals: super::ImageRenewals(renewals),
                reply,
            } => {
                let result = self.start_image_session(config, renewals).await;
                let _ = reply.send(Ok(result));
            }
            DeviceTaskMessage::RemoveCable => {
                return self.on_remove_cable().await;
            }
            DeviceTaskMessage::RemoveRadio(owner) => {
                return self.on_remove_radio(&owner);
            }
            DeviceTaskMessage::ResetZero(reply) => {
                self.on_reset_zero().await;
                self.finish_zero(DeviceEventKind::ZeroResult, ZeroOutcome::Done, reply);
            }
            DeviceTaskMessage::SaveZero(reply) => {
                let outcome = self.on_save_zero().await;
                self.finish_zero(DeviceEventKind::SaveZeroResult, outcome, reply);
            }
            DeviceTaskMessage::SubscribeTrackerScreens(reply) => {
                self.sync_screen_groups().await;
                let _ = reply.send(Ok(self.screen_groups.subscribe()));
            }
            DeviceTaskMessage::FollowScreenGroup { reply } => {
                let _ = reply.send(self.follow_screen_group().await);
            }
            DeviceTaskMessage::SetOwnExposure { preset, reply } => {
                let _ = reply.send(self.set_own_exposure(preset).await);
            }
            DeviceTaskMessage::SetExposureMode { mode, reply } => {
                let _ = reply.send(self.set_exposure_mode(mode).await);
            }
            DeviceTaskMessage::GetAutoExposure { reply } => {
                let _ = reply.send(self.get_auto_exposure().await);
            }
            DeviceTaskMessage::GetSightOffset(reply) => {
                let _ = reply.send(Ok(self.on_get_sight_offset().await));
            }
            DeviceTaskMessage::Zero {
                translation,
                target,
                tracking_event,
                reply,
            } => {
                let outcome = self.on_zero(translation, target, tracking_event).await;
                self.finish_zero(DeviceEventKind::ZeroResult, outcome, reply);
            }
            DeviceTaskMessage::ClearZero(reply) => {
                self.on_clear_zero().await;
                self.finish_zero(DeviceEventKind::ZeroResult, ZeroOutcome::Done, reply);
            }
            DeviceTaskMessage::UndoZeroChange(reply) => {
                let outcome = self.on_undo_zero_change().await;
                self.finish_zero(DeviceEventKind::ZeroResult, outcome, reply);
            }
            DeviceTaskMessage::WriteVendor(tag, data) => self.on_write_vendor(tag, &data).await,
            DeviceTaskMessage::OtaExchange { frame, reply } => {
                let result = self.on_ota_exchange(&frame).await;
                let _ = reply.send(result);
            }
            DeviceTaskMessage::WriteOtaObject {
                total,
                offset,
                bytes,
                crc,
                reply,
            } => {
                let result = self
                    .on_write_ota_object(total as usize, offset, &bytes, crc)
                    .await;
                let _ = reply.send(result);
            }
            DeviceTaskMessage::ReadRegister {
                port,
                bank,
                address,
                reply,
            } => self.on_read_register(port, bank, address, reply).await,
            DeviceTaskMessage::WriteRegister {
                port,
                bank,
                address,
                data,
                reply,
            } => {
                self.on_write_register(port, bank, address, data, reply)
                    .await;
            }
            DeviceTaskMessage::ReadConfig { kind, reply } => {
                self.on_read_config(kind, reply).await;
            }
            DeviceTaskMessage::WriteConfig { kind, value, reply } => {
                self.on_write_config(kind, value, reply).await;
            }
            DeviceTaskMessage::FlashSettings { reply } => self.on_flash_settings(reply).await,
            DeviceTaskMessage::StartPairing { timeout_ms, reply } => {
                self.on_start_pairing(timeout_ms, reply).await;
            }
            DeviceTaskMessage::CancelPairing { reply } => self.on_cancel_pairing(reply).await,
            DeviceTaskMessage::PairingLink { reply } => {
                let _ = reply.send(self.pairing_link());
            }
            DeviceTaskMessage::ClearBond { reply } => self.on_clear_bond(reply).await,
            DeviceTaskMessage::ListBonds { reply } => self.on_list_bonds(reply).await,
            DeviceTaskMessage::RemoveBond { bd_addr, reply } => {
                self.on_remove_bond(bd_addr, reply).await;
            }
            DeviceTaskMessage::PairSystemBluetooth { timeout_ms, reply } => {
                self.on_pair_system_bluetooth(timeout_ms, reply);
            }
            DeviceTaskMessage::SetDeviceName { name, reply } => {
                self.on_set_device_name(name, reply).await;
            }
            DeviceTaskMessage::AddRadio {
                device,
                hub,
                address,
                owner,
            } => {
                self.on_add_radio(device, hub, address, owner).await;
            }
            DeviceTaskMessage::AddCable { device, dfu } => {
                self.on_add_cable(device, dfu).await;
            }
            DeviceTaskMessage::SetNetCoreVersion(version) => {
                self.on_net_core_version(version).await;
            }
            DeviceTaskMessage::SetBootloaderVersion(version) => {
                self.on_bootloader_version(version).await;
            }
        }
        ControlFlow::Continue(())
    }

    /// A link is attached whose reports can't be used yet: its sensor streams are not running and
    /// could be started, or the camera calibration is missing.
    fn has_unusable_reports(&self) -> bool {
        if self.image_reboot_required {
            return false;
        }
        let stopped = |link: &Link| link.can_stream() && !link.sensors.is_running();
        self.links.iter().any(stopped)
            || (!self.tracker.has_cameras() && self.links.in_use().is_some_and(Link::can_stream))
    }

    /// The links a request can take, in the order to try them.
    fn request_links(&self) -> Vec<VmDevice> {
        self.links.iter().map(|link| link.device.clone()).collect()
    }
}

/// Resolves once `link` closes.
async fn closed(link: Option<&VmDevice>) {
    match link {
        Some(link) => link.closed().await,
        None => std::future::pending().await,
    }
}

async fn finished<T>(task: &mut Option<JoinHandle<T>>) -> Result<T, JoinError> {
    match task {
        Some(task) => task.await,
        None => std::future::pending().await,
    }
}

async fn due(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Reads everything the unit stores, such as its camera calibration.
async fn read_settings(link: &VmDevice, uuid: [u8; 6]) -> Option<GeneralSettings> {
    let via = link.link_name();
    match tokio::time::timeout(SLOW_CALL_TIMEOUT, link.read_all_config()).await {
        Ok(Ok(settings)) => {
            info!("Read the config of device {uuid:02x?} over {via}");
            Some(settings)
        }
        Ok(Err(e)) => {
            warn!("Failed to read the config of device {uuid:02x?} over {via}: {e}");
            None
        }
        Err(_) => {
            warn!("Reading the config of device {uuid:02x?} over {via} timed out");
            None
        }
    }
}

/// Runs `call` for at most `limit`, flattening a failure or a timeout into the error that RPC
/// replies carry.
async fn call_with_timeout<T>(
    limit: Duration,
    call_name: &str,
    call: impl Future<Output = odyssey_usb::Result<T>>,
) -> Result<T, TaskError> {
    match tokio::time::timeout(limit, call).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(format!("{call_name} timed out").into()),
    }
}

/// [`call_with_timeout`] over each of `links` in turn until one succeeds. The error is the
/// last link's. While the cable is in, the first link is USB and a request caught by the
/// unplug fails there before the scan notices, while the unit already listens on BLE.
async fn call_over_links<T, Call, Fut>(
    links: &[VmDevice],
    limit: Duration,
    call_name: &str,
    call: Call,
) -> Result<T, TaskError>
where
    Call: Fn(VmDevice) -> Fut,
    Fut: Future<Output = odyssey_usb::Result<T>>,
{
    let mut result = Err(TaskError::not_connected(format!(
        "{call_name}: no device available"
    )));
    for (attempt, link) in links.iter().enumerate() {
        if let Err(e) = &result
            && attempt > 0
        {
            warn!("{call_name} failed ({e}), trying the next link");
        }
        result = call_with_timeout(limit, call_name, call(link.clone())).await;
        if result.is_ok() {
            break;
        }
    }
    result
}
