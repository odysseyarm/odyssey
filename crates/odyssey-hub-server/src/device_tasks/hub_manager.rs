//! The hub manager task: one per dongle, serving the units the dongle reaches over Bluetooth.
//!
//! It follows the dongle's snapshots of connected units (`snapshot`), reads its bonds
//! (`dongle`) and routes the dongle's commands (`commands`).

mod commands;
mod dongle;
mod snapshot;

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use backon::{ConstantBuilder, Retryable as _};
use futures::stream::{self, BoxStream, StreamExt as _};
use futures_concurrency::stream::Merge as _;
use odyssey_hub_common::events::Event;
use odyssey_usb::Result;
use odyssey_usb::device::{DeviceSnapshot, MuxDevice, PairingEvent};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{MissedTickBehavior, interval};
use tokio_stream::wrappers::ReceiverStream;
use tracing::{Instrument as _, debug, error, info, warn};

use self::commands::ControlCommand;
use self::dongle::DongleIdentity;
use super::context::{DeviceAddress, DeviceTaskContext};
use super::device_handles::DeviceHandles;
use super::messages::{
    DeviceTaskMessage, DongleInfo, DongleState, DongleTaskMessage, Message, pairing_failure,
};

/// Consecutive failed connect attempts to a dongle-reported device before the hub
/// manager waits for a fresh snapshot instead of retrying on its own.
const MAX_HUB_CONNECT_ATTEMPTS: u8 = 5;
use crate::device_list::Finder;
use crate::log_spans;

/// How often devices whose connect failed are retried.
const RETRY_TICK_INTERVAL: Duration = Duration::from_secs(2);

const INITIAL_DEVICE_REQUEST_ATTEMPTS: u8 = 3;
const INITIAL_DEVICE_REQUEST_RETRY_DELAY: Duration = Duration::from_millis(200);

/// Capacity of the dongle's command channel.
const DONGLE_COMMAND_CHANNEL_CAPACITY: usize = 32;

/// Everything a hub manager needs to start.
pub(super) struct HubManagerInit {
    pub(super) hub: MuxDevice,
    pub(super) serial: String,
    pub(super) context: DeviceTaskContext,
    pub(super) device_handles: DeviceHandles,
    pub(super) shutdown: oneshot::Receiver<()>,
}

/// Events from the hub manager's merged stream.
enum HubEvent {
    Snapshot(Result<DeviceSnapshot>),
    /// Timer tick. Re-drives snapshot processing for devices that failed to connect.
    Retry,
    Command(ControlCommand),
}

/// A unit the dongle reports that answered.
enum HubUnit {
    /// Its handler has the dongle's link. `commands` reaches the handler that took it, not a
    /// replacement that happens to have the same UUID after a reboot.
    Served {
        uuid: DeviceAddress,
        commands: mpsc::Sender<DeviceTaskMessage>,
    },
    /// Only in the device list, under this UUID.
    Listed(DeviceAddress),
}

/// Manages one dongle: tracks which units it reports over Bluetooth, gives each a
/// handler (or attaches the dongle's events to the handler a cable already created), and
/// serves the dongle's own commands (pairing, bonds).
pub(super) struct HubManager {
    context: DeviceTaskContext,
    device_handles: DeviceHandles,
    hub: MuxDevice,
    serial: String,
    dongle: DongleIdentity,
    /// Unique to this manager incarnation, even when a dongle reconnects at the same address.
    events_owner: Arc<()>,
    /// Keyed by BLE address (not UUID) so snapshot diffs work even when a unit's UUID differs
    /// from its BLE address.
    units: HashMap<DeviceAddress, HubUnit>,
    /// The bonds the dongle listed last. It can fail to list them while it still has them.
    bonded: Vec<DeviceAddress>,
    last_snapshot: DeviceSnapshot,
    /// Consecutive failed connect attempts, by BLE address.
    failed_adds: HashMap<DeviceAddress, u8>,
}

impl HubUnit {
    fn lost_its_handler(&self) -> bool {
        matches!(self, Self::Served { commands, .. } if commands.is_closed())
    }
}

impl HubManager {
    /// Serves the dongle until it disconnects or `shutdown` fires. Runs on a task of its own,
    /// whose end the caller watches for (see `UsbDeviceManager::on_hub_device`).
    pub(super) async fn serve(init: HubManagerInit) {
        let span = log_spans::dongle(&init.serial);
        async {
            tracing::info!("Hub manager task started for hub {}", init.serial);
            let (manager, commands, shutdown) = Self::register(init).await;
            manager.run(commands, shutdown).await;
        }
        .instrument(span)
        .await;
    }

    /// Registers the dongle in the dongle list and opens its command channel.
    async fn register(
        init: HubManagerInit,
    ) -> (
        Self,
        mpsc::Receiver<DongleTaskMessage>,
        oneshot::Receiver<()>,
    ) {
        let HubManagerInit {
            hub,
            serial,
            context,
            device_handles,
            shutdown,
        } = init;
        let dongle = DongleIdentity::from_hello(&hub, &serial);
        let mut manager = Self {
            context,
            device_handles,
            hub,
            serial,
            dongle,
            events_owner: Arc::new(()),
            units: HashMap::new(),
            bonded: Vec::new(),
            last_snapshot: DeviceSnapshot::new(),
            failed_adds: HashMap::new(),
        };

        manager.list_bonds_at_startup().await;
        let (commands_tx, commands_rx) = mpsc::channel(DONGLE_COMMAND_CHANNEL_CAPACITY);
        manager
            .context
            .send_message(Message::DongleConnect(manager.dongle_info(), commands_tx))
            .await;
        tracing::info!("Registered dongle '{}' in dongle list", manager.dongle.id);
        (manager, commands_rx, shutdown)
    }

    async fn run(
        mut self,
        commands: mpsc::Receiver<DongleTaskMessage>,
        mut shutdown: oneshot::Receiver<()>,
    ) {
        let (commands, commands_lifetime) = commands::dispatch(self.hub.clone(), commands);
        let initial_devices = self.request_initial_devices().await;
        let mut events = self.event_stream(initial_devices, commands);

        loop {
            let event = tokio::select! {
                biased;
                _ = &mut shutdown => break,
                event = events.next() => match event {
                    Some(event) => event,
                    None => break,
                },
            };
            let flow = match event {
                HubEvent::Snapshot(snapshot) => self.on_snapshot_received(snapshot).await,
                HubEvent::Retry => {
                    self.on_retry_tick().await;
                    ControlFlow::Continue(())
                }
                HubEvent::Command(command) => {
                    self.on_dongle_command(command).await;
                    ControlFlow::Continue(())
                }
            };
            if flow.is_break() {
                break;
            }
        }

        drop(commands_lifetime);
        self.shut_down().await;
    }

    /// Requests the initial device list, with retries.
    async fn request_initial_devices(&self) -> Option<DeviceSnapshot> {
        let mut attempt = 0u8;
        match (|| self.hub.request_devices())
            .retry(
                ConstantBuilder::default()
                    .with_delay(INITIAL_DEVICE_REQUEST_RETRY_DELAY)
                    .with_max_times(usize::from(INITIAL_DEVICE_REQUEST_ATTEMPTS - 1)),
            )
            .notify(|e, _delay| {
                attempt += 1;
                debug!("Failed to request devices (attempt {attempt}): {e}, retrying...");
            })
            .await
        {
            Ok(list) => {
                if !list.is_empty() {
                    tracing::info!("Hub manager found {} devices on startup", list.len());
                }
                Some(list)
            }
            Err(e) => {
                warn!(
                    "Failed to request devices after {INITIAL_DEVICE_REQUEST_ATTEMPTS} attempts: {e}"
                );
                None
            }
        }
    }

    /// Merges the hub's device snapshots, the retry ticks and the dongle's commands into one
    /// tagged stream under one supervising loop.
    fn event_stream(
        &self,
        initial_devices: Option<DeviceSnapshot>,
        commands: mpsc::Receiver<ControlCommand>,
    ) -> BoxStream<'static, HubEvent> {
        // The dongle sends a snapshot whenever its device list changes.
        info!("Creating snapshot stream for hub");
        let snapshots = stream::unfold(self.hub.clone(), |hub| async move {
            debug!("Waiting for device snapshot from hub...");
            let snapshot = hub.receive_snapshot().await;
            match &snapshot {
                Ok(devices) => {
                    info!(
                        "receive_snapshot returned Ok with {} devices",
                        devices.len()
                    );
                }
                Err(e) => error!("receive_snapshot returned Err: {:?}", e),
            }
            Some((HubEvent::Snapshot(snapshot), hub))
        });
        let snapshots = match initial_devices {
            Some(devices) => {
                info!(
                    "Prepending {} initial devices to snapshot stream",
                    devices.len()
                );
                stream::once(async move { HubEvent::Snapshot(Ok(devices)) })
                    .chain(snapshots)
                    .boxed()
            }
            None => snapshots.boxed(),
        };

        // Delay: a blocked connect attempt must not leave a burst of overdue ticks that
        // would fire retries back to back.
        let mut retry_interval = interval(RETRY_TICK_INTERVAL);
        retry_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let retry_ticks = stream::unfold(retry_interval, |mut interval| async move {
            interval.tick().await;
            Some((HubEvent::Retry, interval))
        });

        let command_events = ReceiverStream::new(commands).map(HubEvent::Command);
        (snapshots, retry_ticks, command_events).merge().boxed()
    }

    /// A tick only matters while some device failed to connect and still has attempts left, or
    /// lost its handler while the dongle kept the link. Then the last snapshot runs again so the
    /// device is retried even though the dongle sends no new snapshot.
    async fn on_retry_tick(&mut self) {
        let failed = self
            .failed_adds
            .values()
            .any(|attempts| *attempts < MAX_HUB_CONNECT_ATTEMPTS);
        // A handler that ends drops the messages it hasn't read, this dongle's link among them.
        let lost_handler = self.units.values().any(HubUnit::lost_its_handler);
        if !failed && !lost_handler {
            return;
        }
        let snapshot = self.last_snapshot.clone();
        self.on_snapshot(snapshot, true).await;
    }

    /// `Break` means the hub is gone and the manager should end.
    async fn on_snapshot_received(&mut self, snapshot: Result<DeviceSnapshot>) -> ControlFlow<()> {
        match snapshot {
            Ok(devices) => {
                self.on_snapshot(devices, false).await;
                ControlFlow::Continue(())
            }
            Err(e) => {
                tracing::error!(
                    "Hub manager receive error - hub likely disconnected: {:?}",
                    e
                );
                // Any receive error, a closed channel included, ends the manager.
                ControlFlow::Break(())
            }
        }
    }

    async fn on_dongle_command(&mut self, command: ControlCommand) {
        match command {
            ControlCommand::StartPairing { timeout_ms, reply } => {
                let result = self
                    .hub
                    .start_pairing(timeout_ms)
                    .await
                    .map_err(|e| e.to_string());
                if result.is_ok() {
                    self.spawn_pairing_result_watcher();
                }
                let _ = reply.send(result);
            }
            ControlCommand::CancelPairing { reply } => {
                let result = self.hub.cancel_pairing().await.map_err(|e| e.to_string());
                let _ = reply.send(result);
            }
            ControlCommand::ClearBonds { reply } => {
                let result = self.hub.clear_bonds().await.map_err(|e| e.to_string());
                if result.is_ok() {
                    self.bonded.clear();
                    self.context
                        .send_message(Message::DongleUpdate(self.dongle_info()))
                        .await;
                }
                let _ = reply.send(result);
            }
        }
    }

    /// Reports the outcome of a pairing attempt as a `DonglePairingResult` event once the
    /// dongle settles it. An attempt that a newer one replaces reports nothing.
    ///
    /// Detached on purpose: it only waits for one answer from the dongle and broadcasts it,
    /// and it ends on its own when the hub disconnects.
    fn spawn_pairing_result_watcher(&self) {
        let hub = self.hub.clone();
        let context = self.context.clone();
        let dongle_id = self.dongle.id.clone();
        tokio::spawn(
            async move {
                let (success, paired_address, paired_name, error) =
                    match hub.wait_pairing_event().await {
                        Ok(PairingEvent::Result(device)) => {
                            (true, device.addr, device.name.to_string(), String::new())
                        }
                        Ok(PairingEvent::Failed(error)) => {
                            (false, [0; 6], String::new(), pairing_failure(error).into())
                        }
                        // The newer attempt has a watcher of its own.
                        Err(odyssey_usb::Error::PairingReplaced) => return,
                        Err(e) => (false, [0; 6], String::new(), e.to_string()),
                    };
                if success && !paired_name.is_empty() {
                    tracing::info!(
                        "pairing: storing name {:?} for addr={:02x?}",
                        paired_name,
                        paired_address
                    );
                    context
                        .bond_names
                        .lock()
                        .await
                        .insert(paired_address, paired_name.clone());
                }
                let _ = context.event_sender.send(Event::DonglePairingResult {
                    dongle_id,
                    success,
                    paired_address,
                    paired_name,
                    error,
                });
            }
            .in_current_span(),
        );
    }

    /// Unregisters the dongle and takes its Bluetooth events away from the units it served.
    async fn shut_down(mut self) {
        self.context
            .send_message(Message::DongleDisconnect(self.dongle.id.clone()))
            .await;
        tracing::info!("Unregistered dongle '{}' from dongle list", self.dongle.id);

        tracing::info!(
            "Hub manager task ending for hub {:?}, cleaning up {} devices",
            self.serial,
            self.units.len()
        );
        for (address, unit) in std::mem::take(&mut self.units) {
            self.release(address, unit).await;
        }
        tracing::info!("Hub manager task ended for hub {}", self.serial);
    }

    /// Takes back what the hub manager gave a unit that the dongle doesn't reach any more.
    async fn release(&self, address: DeviceAddress, unit: HubUnit) {
        match unit {
            // The handler decides whether to continue (if it has USB control) or exit. It sends
            // Disconnect itself if it has no remaining connections.
            HubUnit::Served { uuid, commands } => {
                tracing::info!(
                    "Sending RemoveEventsDevice for addr {address:02x?} (UUID {uuid:02x?}, may \
                     still have USB control)"
                );
                let _ = commands
                    .send(DeviceTaskMessage::RemoveEventsDevice(Arc::clone(
                        &self.events_owner,
                    )))
                    .await;
            }
            HubUnit::Listed(uuid) => {
                self.context
                    .send_message(Message::Lost(self.finder(), uuid))
                    .await;
            }
        }
    }

    fn finder(&self) -> Finder {
        Finder::Dongle(self.dongle.id.clone())
    }

    fn dongle_info(&self) -> DongleInfo {
        self.dongle
            .info(self.units.keys().copied().collect(), self.bonded.clone())
    }
}

/// Lists a dongle the hub does not talk to, as `state` says, until `shutdown` fires or its
/// sender drops.
pub(super) async fn list_unserved_dongle(
    context: DeviceTaskContext,
    id: String,
    state: DongleState,
    shutdown: oneshot::Receiver<()>,
) {
    context
        .send_message(unserved_dongle(id.clone(), state))
        .await;
    let _ = shutdown.await;
    context.send_message(Message::DongleDisconnect(id)).await;
}

/// The message that lists a dongle the hub does not talk to. The dongle list gets a closed
/// channel, so every command to it fails at once.
pub(super) fn unserved_dongle(id: String, state: DongleState) -> Message {
    let (commands, _) = mpsc::channel(1);
    let info = DongleInfo {
        id,
        protocol_version: [0, 0, 0],
        firmware_version: [0, 0, 0],
        firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
        connected_devices: Vec::new(),
        bonded_devices: Vec::new(),
        state,
    };
    Message::DongleConnect(info, commands)
}

#[cfg(test)]
mod tests {
    use tokio::sync::broadcast;

    use super::*;
    use crate::device_tasks::context::SavedSettings;

    const WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn an_unserved_dongle_is_listed_without_a_live_channel_until_it_is_unplugged() {
        let (message_channel, mut messages) = mpsc::channel(8);
        let context = DeviceTaskContext::new(
            message_channel,
            broadcast::channel(8).0,
            SavedSettings::default(),
        );
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(list_unserved_dongle(
            context,
            "serial".to_owned(),
            DongleState::UpdateRequired,
            shutdown_rx,
        ));

        let message = tokio::time::timeout(WAIT, messages.recv())
            .await
            .expect("the dongle is listed");
        let Some(Message::DongleConnect(info, commands)) = message else {
            panic!("expected DongleConnect");
        };
        assert_eq!(info.id, "serial");
        assert_eq!(info.state, DongleState::UpdateRequired);
        assert!(commands.is_closed(), "no command may reach the dongle");

        shutdown.send(()).expect("the task is waiting");
        let message = tokio::time::timeout(WAIT, messages.recv())
            .await
            .expect("the dongle is unlisted");
        assert!(matches!(message, Some(Message::DongleDisconnect(id)) if id == "serial"));
        task.await.expect("the task ends");
    }

    #[cfg(feature = "sim")]
    mod served {
        use std::sync::atomic::{AtomicBool, Ordering};

        use odyssey_protocol::v1::frame::{Item, Reader, Writer};
        use odyssey_protocol::v1::{
            BondedDevice, Capabilities, Channel, DeviceKind, DongleRequest, DongleResponse,
            DongleToHost, Error as WireError, Hello, HostToDongle,
        };
        use odyssey_protocol::{DeviceName, FirmwareVersion, List};
        use odyssey_usb::device::Session;
        use tokio_util::task::AbortOnDropHandle;

        use super::*;

        const TRANSFER_LIMIT: usize = 512;
        const SILENT_UNIT: DeviceAddress = [8; 6];
        const NO_UNITS: [DeviceAddress; 0] = [];

        /// A dongle that reports the units a test gives it. None of them answers. It has a bond
        /// with [`SILENT_UNIT`].
        #[derive(Clone)]
        struct FakeDongle {
            replies: mpsc::Sender<(Channel, Vec<u8>)>,
            /// Whether it fails at everything to do with its bonds.
            bonds_fail: Arc<AtomicBool>,
        }

        impl FakeDongle {
            async fn connect() -> (Self, MuxDevice) {
                let (outgoing, mut transfers) = mpsc::channel::<Vec<u8>>(64);
                let (replies, incoming) = mpsc::channel(64);
                let dongle = Self {
                    replies,
                    bonds_fail: Arc::default(),
                };
                let answers = dongle.clone();
                tokio::spawn(async move {
                    while let Some(transfer) = transfers.recv().await {
                        for item in Reader::<HostToDongle>::new(Channel::Control, &transfer) {
                            let Item::Message(HostToDongle::Request { id, body }) = item else {
                                continue;
                            };
                            let key = body.key();
                            let result = answers.answer(&body);
                            answers
                                .send(&DongleToHost::Response { id, key, result })
                                .await;
                        }
                    }
                });
                let session = MuxDevice::connect_simulated(
                    odyssey_protocol::USB_INTERFACE_PROTOCOL,
                    outgoing,
                    incoming,
                )
                .await;
                let Ok(Session::Ready { device, .. }) = session else {
                    panic!("the dongle connects");
                };
                (dongle, device)
            }

            async fn send(&self, message: &DongleToHost) {
                let mut buffer = [0; TRANSFER_LIMIT];
                let mut writer = Writer::new(&mut buffer, TRANSFER_LIMIT);
                writer.push(message).expect("fits one transfer");
                let transfer = writer.finish().to_vec();
                let _ = self.replies.send((Channel::Control, transfer)).await;
            }

            async fn reports(&self, units: &[DeviceAddress]) {
                let units = List(heapless::Vec::from_slice(units).expect("they fit"));
                self.send(&DongleToHost::DevicesChanged(units)).await;
            }

            fn answer(&self, request: &DongleRequest) -> Result<DongleResponse, WireError> {
                match request {
                    DongleRequest::Hello(_) => Ok(DongleResponse::Hello(Hello::new(
                        DeviceKind::Dongle,
                        odyssey_protocol::ProductId::Mux as u16,
                        [9; 6],
                        FirmwareVersion::default(),
                        Capabilities::default(),
                        TRANSFER_LIMIT as u16,
                    ))),
                    DongleRequest::ListDevices => Ok(DongleResponse::Devices(List::default())),
                    DongleRequest::ListBonds | DongleRequest::ClearBonds
                        if self.bonds_fail.load(Ordering::Relaxed) =>
                    {
                        Err(WireError::Failed)
                    }
                    DongleRequest::ListBonds => {
                        let bond = BondedDevice {
                            addr: SILENT_UNIT,
                            name: DeviceName::default(),
                        };
                        let bonds = heapless::Vec::from_slice(&[bond]).expect("one fits");
                        Ok(DongleResponse::Bonds(List(bonds)))
                    }
                    DongleRequest::ClearBonds | DongleRequest::SubscribeDevices => {
                        Ok(DongleResponse::Ok)
                    }
                    _ => Err(WireError::Unsupported),
                }
            }
        }

        async fn next(messages: &mut mpsc::Receiver<Message>) -> Message {
            tokio::time::timeout(Duration::from_secs(60), messages.recv())
                .await
                .expect("the hub manager reports")
                .expect("the hub manager runs")
        }

        /// The dongle's next entry in the dongle list.
        async fn updated(messages: &mut mpsc::Receiver<Message>) -> DongleInfo {
            loop {
                if let Message::DongleUpdate(dongle) = next(messages).await {
                    return dongle;
                }
            }
        }

        fn init(hub: MuxDevice) -> (HubManagerInit, mpsc::Receiver<Message>, oneshot::Sender<()>) {
            let (message_channel, messages) = mpsc::channel(64);
            let (shutdown, shutdown_rx) = oneshot::channel();
            let context = DeviceTaskContext::new(
                message_channel,
                broadcast::channel(8).0,
                SavedSettings::default(),
            );
            let init = HubManagerInit {
                hub,
                serial: "serial".to_owned(),
                context,
                device_handles: DeviceHandles::default(),
                shutdown: shutdown_rx,
            };
            (init, messages, shutdown)
        }

        #[tokio::test(start_paused = true)]
        async fn a_unit_that_cannot_be_served_is_listed_while_the_dongle_reaches_it() {
            let (dongle, hub) = FakeDongle::connect().await;
            let (init, mut messages, shutdown) = init(hub);
            let task = tokio::spawn(HubManager::serve(init));
            assert!(matches!(
                next(&mut messages).await,
                Message::DongleConnect(..)
            ));
            assert_eq!(updated(&mut messages).await.connected_devices, NO_UNITS);

            dongle.reports(&[SILENT_UNIT]).await;
            assert!(matches!(next(&mut messages).await,
                Message::Found(_, unit) if unit.uuid == SILENT_UNIT));
            assert_eq!(
                updated(&mut messages).await.connected_devices,
                [SILENT_UNIT]
            );
            dongle.reports(&[]).await;
            assert!(matches!(next(&mut messages).await,
                Message::Lost(_, uuid) if uuid == SILENT_UNIT));
            assert_eq!(updated(&mut messages).await.connected_devices, NO_UNITS);

            dongle.reports(&[SILENT_UNIT]).await;
            assert_eq!(
                updated(&mut messages).await.connected_devices,
                [SILENT_UNIT]
            );
            shutdown.send(()).expect("the dongle is served");
            assert!(matches!(
                next(&mut messages).await,
                Message::DongleDisconnect(_)
            ));
            assert!(matches!(next(&mut messages).await,
                Message::Lost(_, uuid) if uuid == SILENT_UNIT));
            task.await.expect("the task ends");
        }

        #[tokio::test(start_paused = true)]
        async fn a_dongle_that_fails_to_list_its_bonds_keeps_the_ones_it_had() {
            let (dongle, hub) = FakeDongle::connect().await;
            let (init, mut messages, _shutdown) = init(hub);
            let _task = AbortOnDropHandle::new(tokio::spawn(HubManager::serve(init)));
            let Message::DongleConnect(connected, commands) = next(&mut messages).await else {
                panic!("expected DongleConnect");
            };
            assert_eq!(connected.bonded_devices, [SILENT_UNIT]);
            let clear_bonds = async || {
                let (reply, answer) = oneshot::channel();
                let sent = commands.send(DongleTaskMessage::ClearBonds { reply }).await;
                sent.expect("the hub manager runs");
                answer.await.expect("the hub manager answers")
            };
            assert_eq!(updated(&mut messages).await.bonded_devices, [SILENT_UNIT]);

            dongle.bonds_fail.store(true, Ordering::Relaxed);
            dongle.reports(&[]).await;
            assert_eq!(updated(&mut messages).await.bonded_devices, [SILENT_UNIT]);
            clear_bonds().await.expect_err("the dongle fails");
            dongle.reports(&[]).await;
            assert_eq!(updated(&mut messages).await.bonded_devices, [SILENT_UNIT]);

            dongle.bonds_fail.store(false, Ordering::Relaxed);
            clear_bonds().await.expect("the dongle clears them");
            assert_eq!(updated(&mut messages).await.bonded_devices, NO_UNITS);
            dongle.bonds_fail.store(true, Ordering::Relaxed);
            dongle.reports(&[]).await;
            assert_eq!(updated(&mut messages).await.bonded_devices, NO_UNITS);
        }
    }
}
