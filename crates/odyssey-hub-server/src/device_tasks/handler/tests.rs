//! The handler's message loop, driven without hardware: a handler with no connections
//! still serves every message that does not need a device, and in-process fake links
//! stand in for USB and BLE where a test needs reports to flow.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nalgebra::{Isometry3, Point2, Translation3};
use odyssey_common::ScreenId;
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_protocol::image::{ImageCommand, ImageStatus, ImageStatusCode};
use odyssey_protocol::v1::frame::{Item, Reader, Writer};
use odyssey_protocol::v1::{
    BondedDevice, Capabilities, Channel, DeviceKind, Error as WireError, Hello, HostMsg,
    PairingResult, Request, Response, Stream, StreamAction, TrackingExposure, TransportMode,
    UnitMsg,
};
use odyssey_protocol::{DeviceName, ImpactReport};
use odyssey_usb::device::VmDevice;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::{CALL_TIMEOUT, DeviceConnections, DeviceHandler, DeviceHandlerInit};
use crate::device_tasks::context::{
    Calibrations, DeviceTaskContext, SavedSettings, ScreenCalibrations,
};
use crate::device_tasks::messages::{DeviceTaskMessage, Message, Reply, TaskError};
use crate::device_tasks::sensor_streams::STREAMS_RETRY_INTERVAL;
use crate::device_tasks::tracking::ZeroBasis;
use crate::device_tasks::transport_selection::TransportSelection;
use crate::screen_group_store::ScreenGroupStore;

mod screen_groups;

const UUID: [u8; 6] = [1, 2, 3, 4, 5, 6];
const WAIT: Duration = Duration::from_secs(5);
/// Identity a fake unit reports in its `Hello`.
const IDENTITY: &str = "1.2.3-dev+g0123456789ab.dirty";
/// Transfer size of a fake unit's messages.
const TRANSFER_LIMIT: usize = 512;

struct Harness {
    commands: mpsc::Sender<DeviceTaskMessage>,
    messages: mpsc::Receiver<Message>,
    events: broadcast::Receiver<Event>,
    context: DeviceTaskContext,
    task: tokio::task::JoinHandle<()>,
    cable_in_use: Arc<AtomicBool>,
}

fn device(control: bool) -> Device {
    Device {
        uuid: UUID,
        transport: Transport::UsbMux,
        control,
        dfu: DfuMode::None,
        auto_transport: false,
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0, 0, 0],
        events_transport: EventsTransport::Bluetooth,
        events_connected: false,
        product_id: 0,
        name: Device::name_bytes(""),
        netcore_known: false,
        netcore_version: FirmwareVersion::default(),
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
        availability: odyssey_hub_common::device::DeviceAvailability::default(),
    }
}

/// Every feature a fake unit lists in its `Hello` unless a test narrows it.
const ALL_CAPABILITIES: Capabilities = Capabilities(u32::MAX);

fn hello(capabilities: Capabilities, identity: &str) -> Hello {
    Hello::new(
        DeviceKind::Tracker,
        0x5211,
        UUID,
        identity.parse().expect("valid firmware identity"),
        capabilities,
        512,
    )
}

/// Bonds a fake unit reports.
fn fake_bonds() -> [odyssey_protocol::v1::BondSlot; 2] {
    [
        odyssey_protocol::v1::BondSlot {
            addr: [1, 2, 3, 4, 5, 6],
            connected: true,
        },
        odyssey_protocol::v1::BondSlot {
            addr: [6, 5, 4, 3, 2, 1],
            connected: false,
        },
    ]
}

/// One message as a transfer, with the channel a unit sends it on.
fn encode(message: &UnitMsg) -> (Channel, Vec<u8>) {
    let mut buffer = [0; TRANSFER_LIMIT];
    let mut writer = Writer::new(&mut buffer, TRANSFER_LIMIT);
    writer
        .push(message)
        .expect("a unit message fits one transfer");
    let channel = if message.is_report() {
        Channel::Data
    } else {
        Channel::Control
    };
    (channel, writer.finish().to_vec())
}

/// What a fake unit can do beyond taking writes.
#[derive(Clone, Copy, Debug, Default)]
struct FakeUnit {
    images: bool,
    usb_mode: bool,
    /// Whether it takes the exposure and gain of a screen group.
    presets: bool,
    /// The one exposure it doesn't take, and what it answers.
    refuses: Option<(u8, WireError)>,
    /// The one stream it doesn't start.
    refuses_stream: Option<Stream>,
    /// Its answers about streams never get through.
    loses_streams: bool,
    /// The one exposure it takes without its answer getting through.
    loses: Option<u8>,
    /// How long it takes to save its settings.
    saves_in: Duration,
    /// Its answer about what it supports never gets through.
    loses_features: bool,
    /// The exposure and gain registers it still has from last time. Otherwise it was set to
    /// 100 us at gain 5, which is a drifted setting.
    kept: Option<(u8, u8)>,
}

/// What a fake unit answers a request: it takes writes, stream switches and OTA steps and
/// refuses everything else at once, so reads fail fast instead of timing out.
fn answer(request: &Request, unit: FakeUnit) -> Result<Response, WireError> {
    if let (Request::SetTrackingExposure(set), Some((exposure, error))) = (request, unit.refuses)
        && set.exposure == exposure
    {
        return Err(error);
    }
    if let Request::StreamUpdate(update) = request
        && update.action == StreamAction::Enable
        && Some(update.stream) == unit.refuses_stream
    {
        return Err(WireError::Failed);
    }
    match request {
        Request::Ota(_) => Ok(Response::Ota(
            odyssey_protocol::ota::Status {
                error: odyssey_protocol::ota::Code::Ok,
                app_slot: 0,
                supported: 1,
                staged: 0,
                receiving: None,
                offset: 0,
            }
            .encode(),
        )),
        Request::ListBonds => Ok(Response::Bonds(
            heapless::Vec::from_slice(&fake_bonds())
                .expect("two bonds fit")
                .into(),
        )),
        Request::RemoveBond(_)
        | Request::SetName(_)
        | Request::WriteConfig(_)
        | Request::WriteRegister(_)
        | Request::FlashSettings
        | Request::Reboot
        | Request::PowerOff
        | Request::ClearBonds
        | Request::StartPairing(_)
        | Request::CancelPairing
        | Request::StreamUpdate(_)
        | Request::SetTrackingExposure(_)
        | Request::SetAutoExposure(_) => Ok(Response::Ok),
        Request::GetAutoExposure => Ok(Response::AutoExposure(true)),
        Request::ReadRegister(register) => {
            let (exposure, gain) = unit.kept.unwrap_or((0x81, 5));
            Ok(Response::Register(odyssey_protocol::ReadRegisterResponse {
                bank: register.bank,
                address: register.address,
                data: if register.address == 0x67 {
                    exposure
                } else {
                    gain
                },
            }))
        }
        Request::GetTransportMode if unit.usb_mode => {
            Ok(Response::TransportMode(TransportMode::Usb))
        }
        Request::SupportedEndpoints if unit.presets => {
            let preset = Request::SetTrackingExposure(TrackingExposure {
                exposure: 1,
                gain: 1,
            });
            Ok(Response::SupportedEndpoints(
                heapless::Vec::from_slice(&[preset.key()])
                    .expect("one key fits")
                    .into(),
            ))
        }
        _ => Err(WireError::Unsupported),
    }
}

/// The messages a fake unit sends for `request`. A unit that does not support images refuses
/// image commands.
fn respond(id: u16, request: &Request, unit: FakeUnit) -> Vec<UnitMsg> {
    let key = request.key();
    let Request::ImageCommand(command) = request else {
        return vec![UnitMsg::Response {
            id,
            key,
            result: answer(request, unit),
        }];
    };
    if !unit.images {
        return vec![UnitMsg::Response {
            id,
            key,
            result: Err(WireError::Unsupported),
        }];
    }
    let (generation, status) = match command {
        ImageCommand::Start { generation, .. } => (*generation, ImageStatusCode::Started),
        ImageCommand::Stop { generation } => (*generation, ImageStatusCode::Stopped),
        // A renewal is never answered.
        ImageCommand::Renew { .. } => return Vec::new(),
    };
    vec![
        UnitMsg::Response {
            id,
            key,
            result: Ok(Response::Ok),
        },
        UnitMsg::ImageStatus(ImageStatus { generation, status }),
    ]
}

/// One link to a simulated unit that answers every request with [`respond`].
struct FakeLink {
    device: VmDevice,
    /// Everything the host sent over this link, in order.
    sent: mpsc::UnboundedReceiver<Request>,
    to_host: mpsc::Sender<(Channel, Vec<u8>)>,
    unit: tokio::task::JoinHandle<()>,
}

impl FakeLink {
    fn new() -> Self {
        Self::with_images(false)
    }

    fn with_images(images: bool) -> Self {
        Self::with_hello(images, hello(ALL_CAPABILITIES, IDENTITY))
    }

    /// A unit that lists only `capabilities`.
    fn with_capabilities(images: bool, capabilities: Capabilities) -> Self {
        Self::with_hello(images, hello(capabilities, IDENTITY))
    }

    fn with_hello(images: bool, hello: Hello) -> Self {
        let unit = FakeUnit {
            images,
            ..FakeUnit::default()
        };
        Self::spawn(unit, hello)
    }

    /// A unit that reports its transport mode as USB, as manual-selection firmware does.
    fn with_usb_mode(hello: Hello) -> Self {
        let unit = FakeUnit {
            usb_mode: true,
            ..FakeUnit::default()
        };
        Self::spawn(unit, hello)
    }

    fn spawn(unit: FakeUnit, hello: Hello) -> Self {
        let (writer, mut written) = mpsc::channel::<Vec<u8>>(64);
        let (to_host, incoming) = mpsc::channel::<(Channel, Vec<u8>)>(64);
        let (log, sent) = mpsc::unbounded_channel();
        let replies = to_host.clone();
        let unit = tokio::spawn(async move {
            while let Some(transfer) = written.recv().await {
                for item in Reader::<HostMsg>::new(Channel::Control, &transfer) {
                    let Item::Message(HostMsg::Request { id, body }) = item else {
                        continue;
                    };
                    if matches!(&body, Request::FlashSettings) {
                        tokio::time::sleep(unit.saves_in).await;
                    }
                    let lost = matches!(&body, Request::SetTrackingExposure(set)
                        if Some(set.exposure) == unit.loses)
                        || (unit.loses_features && matches!(&body, Request::SupportedEndpoints))
                        || (unit.loses_streams && matches!(&body, Request::StreamUpdate(_)));
                    for message in respond(id, &body, unit) {
                        if !lost {
                            let _ = replies.send(encode(&message)).await;
                        }
                    }
                    let _ = log.send(body);
                }
            }
        });
        Self {
            device: VmDevice::from_hello_channels(hello, writer, incoming),
            sent,
            to_host,
            unit,
        }
    }

    /// Closes the link the way a fault on the bus does.
    fn fail(self) {
        self.unit.abort();
    }

    /// A USB link whose cable was pulled after the probe: every send fails at once.
    fn unplugged() -> VmDevice {
        let (writer, _) = mpsc::channel::<Vec<u8>>(1);
        let (_, incoming) = mpsc::channel::<(Channel, Vec<u8>)>(1);
        VmDevice::from_hello_channels(hello(ALL_CAPABILITIES, IDENTITY), writer, incoming)
    }

    /// Waits for the host to send a request over this link that `matches`.
    async fn receives(&mut self, matches: impl Fn(&Request) -> bool) -> bool {
        tokio::time::timeout(WAIT, async {
            while let Some(request) = self.sent.recv().await {
                if matches(&request) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    /// The requests sent since the last call, in order.
    fn requests(&mut self) -> Vec<Request> {
        let mut requests = Vec::new();
        while let Ok(request) = self.sent.try_recv() {
            requests.push(request);
        }
        requests
    }

    async fn report_impact(&self, timestamp: u32) {
        self.to_host
            .send(encode(&UnitMsg::ImpactReport(ImpactReport { timestamp })))
            .await
            .expect("fake unit is running");
    }

    /// The stream updates sent since the last call, in order.
    fn stream_actions(&mut self) -> Vec<StreamAction> {
        self.requests()
            .into_iter()
            .filter_map(|request| match request {
                Request::StreamUpdate(update) => Some(update.action),
                _ => None,
            })
            .collect()
    }
}

fn start_handler(device: Device) -> Harness {
    start_handler_with_device(device, None)
}

fn start_handler_with_device(device: Device, owner: Option<Arc<()>>) -> Harness {
    start_handler_with_links(device, owner, None, None)
}

fn start_handler_with_links(
    device: Device,
    owner: Option<Arc<()>>,
    control_device: Option<VmDevice>,
    events_device: Option<VmDevice>,
) -> Harness {
    start_handler_with_screens(
        device,
        owner,
        control_device,
        events_device,
        Calibrations::default(),
        ScreenGroupStore::default(),
    )
}

fn start_handler_with_screens(
    device: Device,
    owner: Option<Arc<()>>,
    control_device: Option<VmDevice>,
    events_device: Option<VmDevice>,
    screens: Calibrations,
    screen_groups: ScreenGroupStore,
) -> Harness {
    let (message_channel, messages) = mpsc::channel(16);
    let (event_sender, events) = broadcast::channel(64);
    let saved = SavedSettings {
        screen_calibrations: ScreenCalibrations::new(screens),
        screen_groups,
        ..SavedSettings::default()
    };
    let context = DeviceTaskContext::new(message_channel, event_sender, saved);
    let connections = DeviceConnections {
        control_device,
        events_device,
    };
    let cable_in_use = Arc::default();
    let (commands, task) = spawn_handler(
        device,
        owner,
        connections,
        context.clone(),
        Arc::clone(&cable_in_use),
    );
    Harness {
        commands,
        messages,
        events,
        context,
        task,
        cable_in_use,
    }
}

fn spawn_handler(
    device: Device,
    owner: Option<Arc<()>>,
    connections: DeviceConnections,
    context: DeviceTaskContext,
    cable_in_use: Arc<AtomicBool>,
) -> (mpsc::Sender<DeviceTaskMessage>, tokio::task::JoinHandle<()>) {
    let (commands, control_rx) = mpsc::channel(16);
    let init = DeviceHandlerInit {
        connections,
        device,
        control_rx,
        context,
        hub_device: None,
        self_tx: commands.downgrade(),
        cable_in_use,
    };
    let task = tokio::spawn(async move {
        let mut handler = DeviceHandler::start(init).await;
        handler.events_owner = owner;
        Box::pin(handler.run()).await;
    });
    (commands, task)
}

/// A unit with automatic transport that is connected over BLE only, streaming.
fn start_auto_unit_over_ble(ble: &FakeLink) -> Harness {
    let mut connected = device(false);
    connected.auto_transport = true;
    connected.events_connected = true;
    start_handler_with_links(connected, None, None, Some(ble.device.clone()))
}

async fn simulated_dongle(simulator: &odyssey_sim::Simulator) -> odyssey_usb::device::MuxDevice {
    simulator
        .handle()
        .execute(odyssey_sim::Command::DongleUsb { plugged: true })
        .await
        .expect("the simulator runs");
    simulator
        .connect_dongle(odyssey_sim::DONGLE_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .expect("the dongle is plugged in")
}

fn is_ota(request: &Request) -> bool {
    matches!(request, Request::Ota(_))
}

#[tokio::test]
async fn ota_uses_usb_instead_of_standby_bluetooth_after_the_cable_goes_in() {
    let mut ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let harness = start_auto_unit_over_ble(&ble);
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.barrier().await;

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::OtaExchange {
            frame: vec![0],
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("handler answers without waiting out a USB timeout")
        .expect("handler is running")
        .expect("OTA query succeeds");

    assert!(usb.receives(is_ota).await);
    for request in ble.requests() {
        assert!(!is_ota(&request), "the frame went over standby Bluetooth");
    }
}

#[tokio::test]
async fn radio_update_is_refused_before_any_traffic_on_a_unit_without_the_ota_capability() {
    let mut ble = FakeLink::with_capabilities(false, Capabilities::default());
    let mut connected = device(false);
    connected.auto_transport = true;
    connected.events_connected = true;
    let harness = start_handler_with_links(connected, None, None, Some(ble.device.clone()));

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::OtaExchange {
            frame: vec![0],
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("handler answers")
        .expect("handler replies")
        .expect_err("the unit lists no OTA support");

    assert!(!ble.requests().iter().any(is_ota));
}

impl Harness {
    async fn ask<T>(
        &self,
        message: impl FnOnce(oneshot::Sender<Result<T, TaskError>>) -> DeviceTaskMessage,
    ) -> Result<T, TaskError> {
        let (reply, answer) = oneshot::channel();
        self.send(message(reply)).await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    /// Messages are handled in order, so once this reply arrives everything sent before
    /// it has been handled. An unknown config kind is refused without touching a link.
    async fn barrier(&self) {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(DeviceTaskMessage::ReadConfig { kind: 9, reply })
            .await
            .expect("handler is running");
        let result = tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies");
        result.expect_err("the handler refuses the request");
    }

    /// Makes a change to the zero, whose answer and event have to agree.
    async fn zero(
        &mut self,
        change: impl FnOnce(Reply<ZeroOutcome>) -> DeviceTaskMessage,
    ) -> ZeroOutcome {
        let outcome = self.ask(change).await.expect("a change has an outcome");
        let DeviceEventKind::ZeroResult(done) = self.next_device_event().await else {
            panic!("everyone else gets a zero result");
        };
        assert_eq!(done, outcome == ZeroOutcome::Done);
        outcome
    }

    async fn save_zero(&mut self) -> ZeroOutcome {
        let saved = self.ask(DeviceTaskMessage::SaveZero).await;
        let outcome = saved.expect("saving has an outcome");
        let DeviceEventKind::SaveZeroResult(done) = self.next_device_event().await else {
            panic!("everyone else gets a save result");
        };
        assert_eq!(done, outcome == ZeroOutcome::Done);
        outcome
    }

    async fn send(&self, message: DeviceTaskMessage) {
        self.commands
            .send(message)
            .await
            .expect("handler is running");
    }

    async fn plug_usb(&self, usb: &FakeLink, transport_selection: TransportSelection) {
        self.send(DeviceTaskMessage::AddControlDevice {
            device: usb.device.clone(),
            dfu: false,
            transport_selection,
        })
        .await;
    }

    /// The tracker disconnects, which ends its handler, and comes back to a new one.
    async fn reconnect(self) -> Self {
        let Self {
            commands,
            messages,
            events,
            context,
            task,
            cable_in_use,
        } = self;
        drop(commands);
        task.await.expect("the handler ends");
        let connections = DeviceConnections {
            control_device: None,
            events_device: None,
        };
        let (commands, task) = spawn_handler(
            device(false),
            None,
            connections,
            context.clone(),
            Arc::clone(&cable_in_use),
        );
        Self {
            commands,
            messages,
            events,
            context,
            task,
            cable_in_use,
        }
    }

    /// The device as last published to the device list.
    async fn next_update(&mut self) -> Device {
        match self.next_message().await {
            Message::UpdateDevice(device) => device,
            Message::Connect(..) => panic!("the device must not be listed again"),
            Message::Disconnect(..) => panic!("the device must not leave the list"),
            _ => panic!("expected UpdateDevice"),
        }
    }

    /// Waits for the impact report with `timestamp` to come out as an event.
    async fn expect_impact(&mut self, timestamp: u32) {
        loop {
            if let DeviceEventKind::ImpactEvent(impact) = self.next_device_event().await
                && impact.timestamp == timestamp
            {
                return;
            }
        }
    }

    async fn expect_any_impact(&mut self) {
        tokio::time::timeout(WAIT, async {
            while !matches!(
                self.next_device_event().await,
                DeviceEventKind::ImpactEvent(_)
            ) {}
        })
        .await
        .expect("an impact arrives");
    }

    async fn next_message(&mut self) -> Message {
        tokio::time::timeout(WAIT, self.messages.recv())
            .await
            .expect("a message arrives")
            .expect("channel open")
    }

    async fn next_device_event(&mut self) -> DeviceEventKind {
        let event = tokio::time::timeout(WAIT, self.events.recv())
            .await
            .expect("an event arrives")
            .expect("channel open");
        let Event::DeviceEvent(DeviceEvent(device, kind)) = event else {
            panic!("expected a device event");
        };
        assert_eq!(device.uuid, UUID);
        kind
    }

    async fn finish(self) -> Device {
        let Self {
            commands,
            mut messages,
            task,
            ..
        } = self;
        drop(commands);
        tokio::time::timeout(WAIT, task)
            .await
            .expect("handler ends")
            .expect("handler does not panic");
        let Some(Message::Disconnect(device)) = messages.recv().await else {
            panic!("a handler that ends reports Disconnect");
        };
        device
    }
}

#[tokio::test]
async fn closing_the_control_channel_ends_the_handler_with_a_disconnect() {
    let harness = start_handler(device(true));
    let device = harness.finish().await;
    assert_eq!(device.uuid, UUID);
}

#[tokio::test]
async fn unknown_config_kind_is_refused() {
    let harness = start_handler(device(false));
    let (reply, answer) = oneshot::channel();
    harness
        .commands
        .send(DeviceTaskMessage::ReadConfig { kind: 9, reply })
        .await
        .unwrap();
    answer
        .await
        .unwrap()
        .expect_err("the handler refuses the request");
}

fn version(text: &str) -> FirmwareVersion {
    text.parse().expect("valid version")
}

#[tokio::test]
async fn net_core_version_is_published_once_per_change() {
    let mut harness = start_handler(device(false));
    harness
        .commands
        .send(DeviceTaskMessage::SetNetCoreVersion(version("0.1.1-dev")))
        .await
        .unwrap();
    let Message::UpdateDevice(updated) = harness.next_message().await else {
        panic!("expected UpdateDevice");
    };
    assert_eq!(updated.netcore_version, version("0.1.1-dev"));
    assert!(updated.netcore_known);

    // Reporting the same version again is not news.
    harness
        .commands
        .send(DeviceTaskMessage::SetNetCoreVersion(version("0.1.1-dev")))
        .await
        .unwrap();
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
}

#[tokio::test]
async fn bootloader_version_is_published_once_per_change() {
    let mut harness = start_handler(device(false));
    harness
        .commands
        .send(DeviceTaskMessage::SetBootloaderVersion(version("0.2.1")))
        .await
        .unwrap();
    let Message::UpdateDevice(updated) = harness.next_message().await else {
        panic!("expected UpdateDevice");
    };
    assert_eq!(updated.bootloader_version, version("0.2.1"));

    harness
        .commands
        .send(DeviceTaskMessage::SetBootloaderVersion(version("0.2.1")))
        .await
        .unwrap();
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
}

#[tokio::test]
async fn losing_the_events_device_of_a_unit_without_control_ends_the_handler() {
    let harness = start_handler(Device {
        events_connected: true,
        ..device(false)
    });
    harness
        .commands
        .send(DeviceTaskMessage::RemoveEventsDevice(Arc::new(())))
        .await
        .unwrap();
    // The handler ends on its own while the command channel is still open.
    let Harness {
        task, mut messages, ..
    } = harness;
    tokio::time::timeout(WAIT, task)
        .await
        .expect("handler ends")
        .unwrap();
    let Some(Message::Disconnect(device)) = messages.recv().await else {
        panic!("a handler that ends reports Disconnect");
    };
    assert!(!device.events_connected);
}

#[tokio::test]
async fn losing_an_ignored_mux_does_not_disconnect_wired_events() {
    let mut connected = device(true);
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let harness = start_handler_with_device(connected, None);
    harness
        .commands
        .send(DeviceTaskMessage::RemoveEventsDevice(Arc::new(())))
        .await
        .unwrap();
    harness.barrier().await;
    let disconnected = harness.finish().await;
    assert!(disconnected.events_connected);
}

#[tokio::test]
async fn departing_old_dongle_cannot_remove_replacement_events() {
    let owner = Arc::new(());
    let harness = start_handler_with_device(
        Device {
            events_connected: true,
            ..device(false)
        },
        Some(Arc::clone(&owner)),
    );
    harness
        .commands
        .send(DeviceTaskMessage::RemoveEventsDevice(Arc::new(())))
        .await
        .unwrap();
    harness.barrier().await;
    harness
        .commands
        .send(DeviceTaskMessage::RemoveEventsDevice(owner))
        .await
        .unwrap();
    let Harness {
        task, mut messages, ..
    } = harness;
    tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
    let Some(Message::Disconnect(disconnected)) = messages.recv().await else {
        panic!("current dongle departure must disconnect the unit");
    };
    assert!(!disconnected.events_connected);
}

#[tokio::test]
async fn zeroing_without_a_pose_reports_failure() {
    let mut harness = start_handler(device(false));
    let outcome = harness
        .zero(|reply| DeviceTaskMessage::Zero {
            translation: Some(Translation3::identity()),
            target: Point2::new(0.5, 0.5),
            tracking_event: None,
            reply,
        })
        .await;
    assert_eq!(outcome, ZeroOutcome::NoAim);
    assert!(harness.context.device_offsets.lock().await.is_empty());
}

const CONFIG_ROOT_ENV: &str = "ODYSSEY_ZERO_TEST_CONFIG_ROOT";

/// Zero results depend on the saved offsets file, so the scenarios run in a child process
/// whose config directory is a scratch one: the simulated config root is process-global.
#[test]
fn reset_and_clear_zero_follow_the_saved_offset() {
    if std::env::var_os(CONFIG_ROOT_ENV).is_some() {
        return;
    }
    let root = std::env::temp_dir().join(format!("odyssey-zero-test-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "device_tasks::handler::tests::zero_scenarios",
            "--include-ignored",
        ])
        .env(CONFIG_ROOT_ENV, &root)
        .status()
        .unwrap();
    std::fs::remove_dir_all(&root).expect("scratch config removable");
    assert!(status.success());
}

#[tokio::test]
#[ignore = "runs inside reset_and_clear_zero_follow_the_saved_offset"]
async fn zero_scenarios() {
    let root = std::env::var_os(CONFIG_ROOT_ENV).expect("started by the parent test");
    let root = std::path::PathBuf::from(root);
    odyssey_hub_common::config::set_simulation_config_root(root.clone()).unwrap();
    let saved = Isometry3::translation(0.0, 0.1, 0.0);
    let unsaved = Isometry3::translation(0.0, 0.0, 0.2);
    let mut harness = start_handler(device(false));
    let offset = |harness: &Harness| {
        let offsets = Arc::clone(&harness.context.device_offsets);
        async move { offsets.lock().await.get(&UUID).copied() }
    };

    // Nothing saved: reset drops the unsaved zero.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, None);

    // Saved: reset restores it after an unsaved zero.
    odyssey_hub_common::config::device_offset_save_async(UUID, Some(saved))
        .await
        .unwrap();
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, Some(saved));

    // Clear removes the offset in memory and keeps the file, with a result that is not a save.
    let outcome = harness.zero(DeviceTaskMessage::ClearZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, None);
    let on_disk = odyssey_hub_common::config::device_offsets_async()
        .await
        .into_value();
    assert_eq!(on_disk.get(&UUID), Some(&saved));

    // Undo brings back the removed zero once.
    for want in [ZeroOutcome::Done, ZeroOutcome::NothingToPutBack] {
        let outcome = harness.zero(DeviceTaskMessage::UndoZeroChange).await;
        assert_eq!(outcome, want);
        assert_eq!(offset(&harness).await, Some(saved));
    }

    // It also brings back a zero that was never saved.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    for change in [
        DeviceTaskMessage::ResetZero,
        DeviceTaskMessage::UndoZeroChange,
    ] {
        assert_eq!(harness.zero(change).await, ZeroOutcome::Done);
    }
    assert_eq!(offset(&harness).await, Some(unsaved));
    harness.context.device_offsets.lock().await.remove(&UUID);

    // Saving a removed zero removes the saved one too.
    assert_eq!(harness.save_zero().await, ZeroOutcome::Done);
    let disk = odyssey_hub_common::config::device_offsets_async()
        .await
        .into_value();
    assert_eq!(disk, HashMap::new());

    let other = [42; 6];
    odyssey_hub_common::config::device_offset_save_async(other, Some(saved))
        .await
        .unwrap();
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(other, unsaved);
    let fitted = Isometry3::translation(0.021, -0.076, 0.);
    odyssey_hub_common::config::device_offset_save_async(UUID, Some(fitted))
        .await
        .unwrap();
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let screen = (
        ScreenId::new(1),
        odyssey_sim::synthetic_screen_calibration(),
    );
    let screens = Arc::new(Calibrations::from_iter([screen]));
    harness.context.screen_calibrations.store(screens);

    let pose = odyssey_hub_common::events::Pose {
        rotation: nalgebra::Matrix3::identity(),
        translation: nalgebra::Vector3::new(0.6, -0.34, 2.5),
    };
    let event = odyssey_hub_common::events::TrackingEvent {
        timestamp: 0,
        aimpoint: nalgebra::Vector2::zeros(),
        pose,
        aim_pose: pose,
        distance: 2.5,
        screen_id: ScreenId::new(1),
    };
    let zero = |translation| {
        move |reply| DeviceTaskMessage::Zero {
            translation,
            target: Point2::new(0.5, 0.5),
            tracking_event: Some(event),
            reply,
        }
    };
    let outcome = harness.zero(zero(None)).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let adjusted = offset(&harness).await.unwrap();
    assert_eq!(adjusted.translation, fitted.translation);
    assert!(adjusted.rotation.angle() > 0.01);

    // A boresighted tracker has an offset of zero, which is a measurement like any other.
    for translation in [Some(Translation3::identity()), None] {
        let outcome = harness.zero(zero(translation)).await;
        assert_eq!(outcome, ZeroOutcome::Done);
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::GetSightOffset(reply)).await;
        assert_eq!(answer.await.unwrap().unwrap(), Some([0.0, 0.0]));
    }
    assert_eq!(harness.save_zero().await, ZeroOutcome::Done);
    let disk = odyssey_hub_common::config::device_offsets_async()
        .await
        .into_value();
    assert_eq!(disk[&UUID].translation, Translation3::identity());
    assert_eq!(disk[&other], saved, "the other tracker's zero wasn't saved");

    // The sight offset belongs to the mount, so it stays for the next zero.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, fitted);
    let sight_offset = [fitted.translation.x, fitted.translation.y];
    for change in [
        Some(DeviceTaskMessage::ClearZero as fn(_) -> _),
        None,
        Some(DeviceTaskMessage::ResetZero),
    ] {
        let outcome = match change {
            Some(change) => harness.zero(change).await,
            None => harness.save_zero().await,
        };
        assert_eq!(outcome, ZeroOutcome::Done);
        assert_eq!(offset(&harness).await, None);
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::GetSightOffset(reply)).await;
        assert_eq!(answer.await.unwrap().unwrap(), Some(sight_offset));
    }
    let disk = odyssey_hub_common::config::sight_offsets_async()
        .await
        .into_value();
    assert_eq!(disk, HashMap::from([(UUID, fitted.translation)]));
    let outcome = harness.zero(zero(None)).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let zero = offset(&harness).await.unwrap();
    assert_eq!(zero.translation, fitted.translation);

    // Nothing can be written once a folder is in the way of the file.
    let file = root.join("device_offsets.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("folder")).unwrap();
    let ZeroOutcome::NotSaved(problem) = harness.save_zero().await else {
        panic!("a zero that can't be written isn't saved");
    };
    let prefix = "reading or writing a settings file failed: ";
    assert!(
        problem
            .strip_prefix(prefix)
            .is_some_and(|cause| !cause.is_empty()),
        "{problem}"
    );
}

/// The next connection starts with other optics, so it has to know how the zero was taken.
#[tokio::test]
async fn a_tracker_that_comes_back_knows_how_its_zero_was_taken() {
    let rotation = nalgebra::UnitQuaternion::from_euler_angles(0.1, 0.2, 0.0);
    let basis = ZeroBasis::moved_to(rotation);
    let expected = format!("{basis:?}");
    let harness = start_handler(device(false));
    let bases = Arc::clone(&harness.context.zero_bases);
    // The handler's task has not run yet.
    bases.try_lock().unwrap().insert(UUID, basis);
    harness.barrier().await;
    assert!(bases.lock().await.is_empty(), "the handler has it");
    drop(harness.commands);
    harness.task.await.expect("the handler ends");
    assert_eq!(format!("{:?}", bases.lock().await[&UUID]), expected);
}

/// Desktop goes on offering the undo, so a tracker that comes back must still have the zero.
#[tokio::test]
async fn a_removed_zero_can_be_put_back_after_the_tracker_reconnects() {
    let zero = Isometry3::translation(0.0, 0.0, 0.2);
    let rotation = nalgebra::UnitQuaternion::from_euler_angles(0.1, 0.2, 0.0);
    let basis = ZeroBasis::moved_to(rotation);
    let expected = format!("{basis:?}");
    let mut harness = start_handler(device(false));
    let offsets = Arc::clone(&harness.context.device_offsets);
    let bases = Arc::clone(&harness.context.zero_bases);
    // The handler's task has not run yet.
    offsets.try_lock().unwrap().insert(UUID, zero);
    bases.try_lock().unwrap().insert(UUID, basis);
    let outcome = harness.zero(DeviceTaskMessage::ClearZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offsets.lock().await.get(&UUID), None);

    // It is put back once, however often the tracker reconnects.
    for want in [ZeroOutcome::Done, ZeroOutcome::NothingToPutBack] {
        harness = harness.reconnect().await;
        let outcome = harness.zero(DeviceTaskMessage::UndoZeroChange).await;
        assert_eq!(outcome, want);
        assert_eq!(offsets.lock().await.get(&UUID), Some(&zero));
    }

    // How it was taken came back with it.
    drop(harness.commands);
    harness.task.await.expect("the handler ends");
    assert_eq!(format!("{:?}", bases.lock().await[&UUID]), expected);
}

fn reads_config(request: &Request) -> bool {
    matches!(request, Request::ReadConfig(_))
}

/// Without the camera calibration there is no aim, and nothing else would ask for it.
#[tokio::test(start_paused = true)]
async fn a_camera_calibration_that_could_not_be_read_is_asked_for_again() {
    let mut link = FakeLink::new();
    let harness = start_handler_with_links(device(false), None, None, Some(link.device.clone()));
    for _ in 0..3 {
        assert!(link.receives(reads_config).await);
        tokio::time::sleep(STREAMS_RETRY_INTERVAL).await;
    }
    let mut cable = FakeLink::new();
    harness
        .plug_usb(&cable, TransportSelection::Automatic)
        .await;
    assert!(cable.receives(reads_config).await);
}

/// The battery stream alone gives no aim.
#[tokio::test(start_paused = true)]
async fn streams_start_again_when_the_markers_did_not() {
    let unit = FakeUnit {
        refuses_stream: Some(Stream::Markers),
        ..FakeUnit::default()
    };
    let mut link = FakeLink::spawn(unit, hello(ALL_CAPABILITIES, IDENTITY));
    let _harness = start_handler_with_links(device(false), None, None, Some(link.device.clone()));
    for _ in 0..3 {
        assert!(
            link.receives(|request| matches!(
                request,
                Request::StreamUpdate(update)
                    if update.stream == Stream::Markers && update.action == StreamAction::Enable
            ))
            .await
        );
        tokio::time::sleep(STREAMS_RETRY_INTERVAL).await;
    }
}

/// The unit can't answer a settings request while it reports, so the hub stops the reports first.
#[tokio::test(start_paused = true)]
async fn reports_come_back_after_a_refused_request() {
    let mut ble = FakeLink::new();
    let harness = start_auto_unit_over_ble(&ble);
    harness.barrier().await;
    ble.requests();
    harness
        .ask(|reply| DeviceTaskMessage::ReadConfig { kind: 0, reply })
        .await
        .expect_err("the fake unit refuses it");
    let actions = ble.stream_actions();
    assert!(actions.contains(&StreamAction::DisableAll));
    assert!(!actions.contains(&StreamAction::Enable));
    assert!(
        ble.receives(|request| matches!(
            request,
            Request::StreamUpdate(update) if update.action == StreamAction::Enable
        ))
        .await
    );
}

fn stops_a_stream(action: StreamAction) -> bool {
    matches!(action, StreamAction::Disable | StreamAction::DisableAll)
}

/// A peer with a different aggregate schema and no per-report keys.
fn mismatched_hello() -> Hello {
    let mut mismatched = hello(ALL_CAPABILITIES, "1.2.3");
    mismatched.data_schema_hash = [0xAA; 8];
    mismatched.extensions.0.clear();
    mismatched
}

#[tokio::test]
async fn a_schema_mismatch_never_marks_events_active_on_a_merged_unit() {
    for (selection, mut usb) in [
        (
            TransportSelection::Automatic,
            FakeLink::with_hello(false, mismatched_hello()),
        ),
        (
            TransportSelection::Manual,
            FakeLink::with_usb_mode(mismatched_hello()),
        ),
    ] {
        let mut harness = start_handler(device(true));

        harness.plug_usb(&usb, selection).await;
        let plugged = harness.next_update().await;

        assert_eq!(plugged.gate, DeviceGate::SchemaMismatch, "{selection:?}");
        let event = tokio::time::timeout(WAIT, harness.events.recv())
            .await
            .expect("a state change event arrives")
            .expect("channel open");
        let Event::DeviceEvent(DeviceEvent(updated, DeviceEventKind::StateChanged)) = event else {
            panic!("expected StateChanged");
        };
        assert_eq!(updated, plugged, "{selection:?}");
        assert!(plugged.control, "{selection:?}");
        assert!(!plugged.events_connected, "{selection:?}");
        assert!(
            !usb.stream_actions().contains(&StreamAction::Enable),
            "{selection:?}: no stream may be subscribed"
        );
    }
}

#[tokio::test]
async fn plugging_usb_into_a_unit_on_ble_keeps_one_device_and_moves_events_to_usb() {
    let ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let mut harness = start_auto_unit_over_ble(&ble);

    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    let plugged = harness.next_update().await;
    harness.barrier().await;

    assert_eq!(plugged.transport, Transport::Usb);
    assert_eq!(plugged.events_transport, EventsTransport::Wired);
    assert!(plugged.events_connected);
    assert!(plugged.control);
    assert!(plugged.auto_transport);
    assert!(
        harness.messages.try_recv().is_err(),
        "plugging in only updates the listed device"
    );
    assert!(
        usb.receives(|request| matches!(
            request,
            Request::StreamUpdate(update) if update.action == StreamAction::Enable
        ))
        .await,
        "streams are subscribed on the new link"
    );
}

#[tokio::test]
async fn reports_from_both_links_are_forwarded_while_usb_carries_the_events() {
    let mut ble = FakeLink::new();
    let usb = FakeLink::new();
    let mut harness = start_auto_unit_over_ble(&ble);
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.next_update().await;

    // The firmware moves to BLE the moment the cable goes, before the USB scan notices.
    ble.report_impact(1).await;
    harness.expect_impact(1).await;
    usb.report_impact(2).await;
    harness.expect_impact(2).await;

    assert!(
        !ble.stream_actions().into_iter().any(stops_a_stream),
        "the standby link's subscriptions are the unit's, and must stay"
    );
}

/// The tracker may be out of the dongle's reach while its cable is in.
#[tokio::test(start_paused = true)]
async fn a_bluetooth_link_that_does_not_answer_never_holds_up_the_cable() {
    let simulator = odyssey_sim::Simulator::new();
    let usb = FakeLink::new();
    let mut ble = FakeLink::spawn(
        FakeUnit {
            loses_streams: true,
            ..FakeUnit::default()
        },
        hello(ALL_CAPABILITIES, IDENTITY),
    );
    let mut harness = start_handler(device(true));
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.barrier().await;

    let started = tokio::time::Instant::now();
    harness
        .send(DeviceTaskMessage::AddEventsDevice {
            device: ble.device.clone(),
            hub: simulated_dongle(&simulator).await,
            address: UUID,
            owner: Arc::new(()),
        })
        .await;
    usb.report_impact(1).await;
    harness.expect_impact(1).await;
    assert_eq!(started.elapsed(), Duration::ZERO, "when the link comes up");

    // Long enough for the hub to give up on the link and ask it again.
    let mut asked = 0;
    for timestamp in 2..1000 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        asked += ble.stream_actions().len();
        let sent = tokio::time::Instant::now();
        usb.report_impact(timestamp).await;
        harness.expect_impact(timestamp).await;
        assert_eq!(sent.elapsed(), Duration::ZERO, "report {timestamp}");
    }
    assert!(asked > 4, "asked {asked} times");
}

#[tokio::test]
async fn firmware_identity_from_hello_updates_device_on_usb_reconnect() {
    let mut usb = FakeLink::with_hello(false, hello(ALL_CAPABILITIES, IDENTITY));
    let mut harness = start_handler_with_links(
        Device {
            events_connected: true,
            ..device(false)
        },
        None,
        None,
        Some(FakeLink::new().device),
    );
    harness.plug_usb(&usb, TransportSelection::Automatic).await;

    let updated = harness.next_update().await;
    assert_eq!(updated.firmware_identity, IDENTITY.parse().unwrap());
    assert!(
        !usb.requests()
            .iter()
            .any(|request| matches!(request, Request::ReadProp(_))),
        "the Hello already carried the identity"
    );
}

#[tokio::test]
async fn a_hello_without_an_identity_keeps_the_known_identity() {
    let mut connected = device(false);
    connected.events_connected = true;
    connected.firmware_identity = IDENTITY.parse().unwrap();
    let mut unidentified = hello(ALL_CAPABILITIES, IDENTITY);
    unidentified.firmware_version = odyssey_protocol::FirmwareVersion::Unknown;
    let usb = FakeLink::with_hello(false, unidentified);
    let mut harness =
        start_handler_with_links(connected.clone(), None, None, Some(FakeLink::new().device));
    harness.plug_usb(&usb, TransportSelection::Automatic).await;

    let updated = harness.next_update().await;
    assert_eq!(updated.firmware_identity, connected.firmware_identity);
}

#[tokio::test]
async fn pulling_usb_keeps_the_device_listed_with_events_over_ble() {
    let mut ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let mut harness = start_auto_unit_over_ble(&ble);
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.next_update().await;

    harness.send(DeviceTaskMessage::RemoveControlDevice).await;
    let unplugged = harness.next_update().await;

    assert_eq!(unplugged.transport, Transport::UsbMux);
    assert_eq!(unplugged.events_transport, EventsTransport::Bluetooth);
    assert!(unplugged.events_connected);
    assert!(!unplugged.control);
    ble.report_impact(3).await;
    harness.expect_impact(3).await;
    assert!(!ble.stream_actions().into_iter().any(stops_a_stream));
    assert!(
        !usb.stream_actions().into_iter().any(stops_a_stream),
        "a stop sent down the dropped link would reach the shared subscriptions"
    );
    harness.barrier().await;
}

/// The cable goes to another computer. It only charges the tracker at first, and then an app there
/// takes the reports, and stops them before the cable is pulled.
#[tokio::test]
async fn a_cable_to_another_computer_takes_the_reports_only_while_an_app_there_wants_them() {
    use odyssey_sim::{Command, DONGLE_UUID, UNIT_UUID};
    use tokio_stream::StreamExt as _;

    let simulator = odyssey_sim::Simulator::new();
    let handle = simulator.handle();
    let plug = |plugged| handle.execute(Command::UnitUsb { plugged });
    handle
        .execute(Command::DongleUsb { plugged: true })
        .await
        .unwrap();
    handle
        .execute(Command::Pair { timeout_ms: 1000 })
        .await
        .unwrap();
    let dongle = simulator
        .connect_dongle(DONGLE_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let ble = VmDevice::open_via_mux(dongle, UNIT_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let mut connected = device(false);
    connected.auto_transport = true;
    connected.events_connected = true;
    let mut harness = start_handler_with_links(connected, None, None, Some(ble));
    harness.barrier().await;
    // The tracker suppresses an impact that follows the last one too soon.
    let advance = Command::Advance { millis: 500 };

    plug(true).await.unwrap();
    handle.execute(Command::Shot).await.unwrap();
    harness.expect_any_impact().await;
    let usb = simulator
        .connect_unit_usb(UNIT_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let mut impacts = usb.stream_impact().await.unwrap();
    // The answer to a request says that the tracker has the ones before it, too.
    usb.read_uuid().await.unwrap();
    handle.execute(advance.clone()).await.unwrap();
    handle.execute(Command::Shot).await.unwrap();
    let impact = tokio::time::timeout(WAIT, impacts.next()).await.unwrap();
    assert!(impact.is_some());
    usb.clear_all_streams().await.unwrap();
    handle.execute(advance).await.unwrap();
    plug(false).await.unwrap();
    harness.events = harness.events.resubscribe();

    handle.execute(Command::Shot).await.unwrap();
    harness.expect_any_impact().await;
}

/// The unit can still be plugged in, so no scan says that it is gone.
#[tokio::test]
async fn a_unit_whose_usb_link_fails_leaves_the_list() {
    let usb = FakeLink::new();
    let mut wired = device(true);
    wired.transport = Transport::Usb;
    wired.events_transport = EventsTransport::Wired;
    wired.events_connected = true;
    let link = Some(usb.device.clone());
    let mut harness = start_handler_with_links(wired, None, link.clone(), link);
    harness.barrier().await;

    usb.fail();
    assert!(matches!(
        harness.next_message().await,
        Message::Disconnect(_)
    ));
    harness.task.await.expect("the handler ends");
}

#[tokio::test]
async fn a_unit_whose_usb_link_fails_goes_on_over_bluetooth() {
    for radio_control in [false, true] {
        let ble = FakeLink::new();
        let usb = FakeLink::new();
        let mut connected = device(radio_control);
        connected.events_connected = true;
        connected.auto_transport = true;
        let mut harness = start_handler_with_links(
            connected,
            None,
            radio_control.then(|| ble.device.clone()),
            Some(ble.device.clone()),
        );
        harness.plug_usb(&usb, TransportSelection::Automatic).await;
        assert_eq!(harness.next_update().await.transport, Transport::Usb);
        assert!(harness.cable_in_use.load(Ordering::Relaxed));

        usb.fail();
        let on_bluetooth = harness.next_update().await;
        assert_eq!(on_bluetooth.transport, Transport::UsbMux);
        assert_eq!(on_bluetooth.control, radio_control);
        assert!(on_bluetooth.events_connected);
        assert!(
            !harness.cable_in_use.load(Ordering::Relaxed),
            "the next scan may probe it"
        );

        // The cable is pulled later, and the scan says so.
        harness.send(DeviceTaskMessage::RemoveControlDevice).await;
        let usb = FakeLink::new();
        harness.plug_usb(&usb, TransportSelection::Automatic).await;
        harness.send(DeviceTaskMessage::RemoveControlDevice).await;
        harness.barrier().await;
        let mut last = None;
        while let Ok(Message::UpdateDevice(device)) = harness.messages.try_recv() {
            last = Some(device);
        }
        let last = last.expect("the cable came and went");
        assert_eq!((last.control, last.events_connected), (radio_control, true));
        ble.report_impact(7).await;
        harness.expect_impact(7).await;
    }
}

/// The scan queues both and marks the new cable at once, so the handler gets to the removal last.
/// Without the mark, every scan tries to open a unit that is in use.
#[tokio::test]
async fn a_quick_replug_keeps_the_new_cable_marked_as_in_use() {
    let ble = FakeLink::new();
    let (first, second) = (FakeLink::new(), FakeLink::new());
    let mut harness = start_auto_unit_over_ble(&ble);
    harness
        .plug_usb(&first, TransportSelection::Automatic)
        .await;
    assert_eq!(harness.next_update().await.transport, Transport::Usb);

    harness.send(DeviceTaskMessage::RemoveControlDevice).await;
    harness.cable_in_use.store(true, Ordering::Relaxed);
    harness
        .plug_usb(&second, TransportSelection::Automatic)
        .await;
    assert_eq!(harness.next_update().await.transport, Transport::UsbMux);
    assert_eq!(harness.next_update().await.transport, Transport::Usb);
    assert!(harness.cable_in_use.load(Ordering::Relaxed));
}

/// The computer's own Bluetooth carries control too, unlike a dongle.
#[tokio::test]
async fn pulling_usb_gives_control_back_to_the_bluetooth_link() {
    let simulator = odyssey_sim::Simulator::new();
    let hub = simulated_dongle(&simulator).await;
    for transport_selection in [TransportSelection::Automatic, TransportSelection::Manual] {
        for moves_to_a_dongle in [false, true] {
            let mut ble = FakeLink::new();
            let (usb, dongle) = (FakeLink::new(), FakeLink::new());
            let mut connected = device(true);
            connected.events_connected = true;
            let owner = Arc::new(());
            let mut harness = start_handler_with_links(
                connected,
                Some(Arc::clone(&owner)),
                Some(ble.device.clone()),
                Some(ble.device.clone()),
            );
            harness.plug_usb(&usb, transport_selection).await;
            if moves_to_a_dongle {
                harness
                    .send(DeviceTaskMessage::RemoveEventsDevice(owner))
                    .await;
                harness
                    .send(DeviceTaskMessage::AddEventsDevice {
                        device: dongle.device.clone(),
                        hub: hub.clone(),
                        address: UUID,
                        owner: Arc::new(()),
                    })
                    .await;
            }
            harness.barrier().await;
            while harness.messages.try_recv().is_ok() {}

            harness.send(DeviceTaskMessage::RemoveControlDevice).await;
            let unplugged = harness.next_update().await;
            assert_eq!(unplugged.transport, Transport::UsbMux);
            assert_eq!(unplugged.control, !moves_to_a_dongle);
            let (reply, answer) = oneshot::channel();
            harness
                .send(DeviceTaskMessage::CancelPairing { reply })
                .await;
            let answer = answer.await.unwrap();
            assert_eq!(answer.is_ok(), !moves_to_a_dongle);
            if !moves_to_a_dongle {
                assert!(ble.receives(|r| matches!(r, Request::CancelPairing)).await);
            }
        }
    }
}

#[tokio::test]
async fn auto_transport_firmware_is_not_asked_to_switch_transport() {
    let mut ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let mut harness = start_auto_unit_over_ble(&ble);
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.next_update().await;
    ble.requests();
    usb.requests();

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::SetTransportMode {
            usb_mode: false,
            reply,
        })
        .await;
    assert_eq!(answer.await.unwrap(), Ok(true));
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
    for request in ble.requests().into_iter().chain(usb.requests()) {
        assert!(
            !matches!(request, Request::SetTransportMode(_)),
            "the unit picks its own transport"
        );
    }
}

#[tokio::test]
async fn legacy_firmware_keeps_manual_transport_when_usb_is_plugged_in() {
    let ble = FakeLink::new();
    let usb = FakeLink::new();
    let mut connected = device(false);
    connected.events_connected = true;
    let mut harness = start_handler_with_links(connected, None, None, Some(ble.device.clone()));

    harness.plug_usb(&usb, TransportSelection::Manual).await;
    let plugged = harness.next_update().await;

    // The transport mode is unreadable on the fake link, so the events stay where they are.
    assert_eq!(plugged.transport, Transport::Usb);
    assert_eq!(plugged.events_transport, EventsTransport::Bluetooth);
    assert!(!plugged.auto_transport);
    ble.report_impact(4).await;
    harness.expect_impact(4).await;

    // A manual transport switch reboots the unit, so the handler ends whatever the outcome.
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::SetTransportMode {
            usb_mode: true,
            reply,
        })
        .await;
    assert!(
        answer.await.unwrap().is_err(),
        "the fake unit refuses the transport switch"
    );
    let Harness {
        task, mut messages, ..
    } = harness;
    tokio::time::timeout(WAIT, task)
        .await
        .expect("handler ends")
        .unwrap();
    assert!(matches!(
        messages.recv().await,
        Some(Message::Disconnect(_))
    ));
}

#[tokio::test]
async fn legacy_firmware_streaming_over_usb_leaves_the_list_when_unplugged() {
    let usb = FakeLink::new();
    let mut wired = device(true);
    wired.transport = Transport::Usb;
    wired.events_transport = EventsTransport::Wired;
    wired.events_connected = true;
    let harness = start_handler_with_links(
        wired,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );

    harness.send(DeviceTaskMessage::RemoveControlDevice).await;
    let Harness {
        task, mut messages, ..
    } = harness;
    tokio::time::timeout(WAIT, task)
        .await
        .expect("handler ends")
        .unwrap();
    assert!(matches!(
        messages.recv().await,
        Some(Message::Disconnect(_))
    ));
}

#[tokio::test]
async fn a_request_that_fails_over_a_pulled_cable_goes_over_ble() {
    let mut ble = FakeLink::new();
    let mut harness = start_auto_unit_over_ble(&ble);
    harness
        .send(DeviceTaskMessage::AddControlDevice {
            device: FakeLink::unplugged(),
            dfu: false,
            transport_selection: TransportSelection::Automatic,
        })
        .await;
    harness.next_update().await;
    ble.stream_actions();

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::WriteConfig {
            kind: 0,
            value: 42,
            reply,
        })
        .await;

    assert_eq!(answer.await.unwrap(), Ok(()));
    assert!(
        ble.receives(|request| matches!(request, Request::WriteConfig(_)))
            .await
    );
}

async fn request_images(
    harness: &Harness,
) -> Result<crate::device_tasks::image_stream::ImageResponseStream, tonic::Status> {
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::StartImages {
            config: odyssey_protocol::image::ImageStreamConfig {
                camera: odyssey_protocol::Port::Nf,
                fps: 5,
            },
            renewals: crate::device_tasks::ImageRenewals(Box::pin(futures::stream::pending())),
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("image request finishes")
        .expect("handler replies")
        .expect("handler serves request")
}

#[tokio::test]
async fn image_capture_rejects_usb_control_with_bluetooth_events() {
    let usb = FakeLink::with_images(true);
    let ble = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.events_connected = true;
    connected.transport = Transport::Usb;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(ble.device.clone()),
    );
    let error = request_images(&harness)
        .await
        .expect_err("BLE is not an image transport");
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
}

#[tokio::test]
async fn image_owner_keeps_independent_reports_and_restarts_after_drop() {
    let mut usb = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let mut harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let images = request_images(&harness).await.expect("image stream starts");
    let error = request_images(&harness)
        .await
        .expect_err("one camera owner per unit");
    assert_eq!(error.code(), tonic::Code::ResourceExhausted);
    usb.report_impact(811).await;
    harness.expect_impact(811).await;
    drop(images);
    let images = request_images(&harness)
        .await
        .expect("capture restarts immediately after cancellation");
    assert!(
        usb.receives(|request| matches!(request, Request::ImageCommand(ImageCommand::Stop { .. })))
            .await,
        "consumer drop stops image capture"
    );
    usb.report_impact(812).await;
    harness.expect_impact(812).await;
    drop(images);
}

/// Over Bluetooth a tracker goes by an address that isn't always its UUID.
#[tokio::test]
async fn a_name_given_over_the_cable_is_known_when_the_tracker_comes_back_over_bluetooth() {
    let address = odyssey_protocol::control::ble_address(UUID);
    assert_ne!(address, UUID);
    let usb = FakeLink::new();
    let harness = start_handler_with_links(device(true), None, Some(usb.device.clone()), None);
    harness
        .ask(|reply| DeviceTaskMessage::SetDeviceName {
            name: "Left".to_owned(),
            reply,
        })
        .await
        .expect("the tracker takes the name");
    // Older firmware advertises with the UUID.
    for address in [address, UUID] {
        assert_eq!(
            harness.context.remembered_name(address).await,
            Device::name_bytes("Left")
        );
    }
}

/// Writing flash is slow, whichever link the request takes.
#[tokio::test(start_paused = true)]
async fn a_tracker_gets_the_same_time_to_save_over_either_link() {
    for over_control in [true, false] {
        let unit = FakeUnit {
            saves_in: CALL_TIMEOUT + Duration::from_secs(1),
            ..FakeUnit::default()
        };
        let link = FakeLink::spawn(unit, hello(ALL_CAPABILITIES, IDENTITY));
        let device_link = Some(link.device.clone());
        let (control, events) = if over_control {
            (device_link, None)
        } else {
            (None, device_link)
        };
        let harness = start_handler_with_links(device(true), None, control, events);
        let (reply, saved) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::FlashSettings { reply })
            .await;
        saved
            .await
            .expect("handler replies")
            .unwrap_or_else(|error| panic!("over_control {over_control}: {error}"));
    }
}

/// An older tracker's sensor stays in image mode until it reboots, and can't answer until then.
#[tokio::test]
async fn sensor_settings_are_refused_until_an_older_tracker_reboots_after_images() {
    use futures::StreamExt as _;

    type Ask<T> = fn(oneshot::Sender<Result<T, TaskError>>) -> DeviceTaskMessage;

    let mut usb = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.product_id = odyssey_protocol::ProductId::AtsLite as u16;
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let mut images = request_images(&harness).await.expect("image stream starts");
    usb.requests();

    let reads: [Ask<u8>; 2] = [
        |reply| DeviceTaskMessage::ReadRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            reply,
        },
        |reply| DeviceTaskMessage::ReadConfig { kind: 0, reply },
    ];
    let writes: [Ask<()>; 3] = [
        |reply| DeviceTaskMessage::WriteRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            data: 1,
            reply,
        },
        |reply| DeviceTaskMessage::WriteConfig {
            kind: 0,
            value: 1,
            reply,
        },
        |reply| DeviceTaskMessage::FlashSettings { reply },
    ];
    for request in reads {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    for request in writes {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    let ended = images.next().await.expect("the stream says why it ends");
    assert_eq!(
        ended.expect_err("the images end").code(),
        tonic::Code::Aborted
    );
    assert!(
        usb.requests()
            .iter()
            .all(|request| matches!(request, Request::ImageCommand(ImageCommand::Stop { .. }))),
        "nothing else reaches the tracker"
    );
}

#[tokio::test]
async fn rejected_image_start_restores_sensor_subscriptions() {
    // A unit without image support refuses the command.
    let usb = FakeLink::new();
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let mut harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let error = request_images(&harness)
        .await
        .expect_err("the unit refuses image capture");
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    usb.report_impact(813).await;
    harness.expect_impact(813).await;
}

#[tokio::test]
async fn image_frames_use_the_events_endpoint_and_end_when_usb_detaches() {
    use futures::StreamExt as _;
    use odyssey_protocol::image::{IMAGE_CHUNK_CAPACITY, ImageChunk};

    let control = FakeLink::new();
    let mut events = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(control.device.clone()),
        Some(events.device.clone()),
    );
    let mut images = request_images(&harness)
        .await
        .expect("wired events endpoint supports images");
    let generation = tokio::time::timeout(WAIT, async {
        loop {
            let request = events.sent.recv().await.expect("events endpoint is open");
            if let Request::ImageCommand(ImageCommand::Start { generation, .. }) = request {
                break generation;
            }
        }
    })
    .await
    .expect("Start is sent to events, not control");
    for offset in (0..98 * 98).step_by(IMAGE_CHUNK_CAPACITY) {
        let len = IMAGE_CHUNK_CAPACITY.min(98 * 98 - offset);
        events
            .to_host
            .send(encode(&UnitMsg::ImageChunk(ImageChunk {
                generation,
                frame_id: 7,
                timestamp_us: 500,
                objects_timestamp_us: 490,
                camera: odyssey_protocol::Port::Nf,
                width: 98,
                height: 98,
                object_count: 0,
                offset: offset as u32,
                len: len as u16,
                data: [27; IMAGE_CHUNK_CAPACITY],
            })))
            .await
            .expect("events packet delivered");
    }
    let frame = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("complete frame arrives")
        .expect("stream stays open")
        .expect("valid image");
    assert_eq!(frame.frame_id, 7);
    assert_eq!(frame.pixels, vec![27; 98 * 98]);
    assert_eq!(frame.objects_timestamp_us, 490);
    harness.send(DeviceTaskMessage::RemoveControlDevice).await;
    let error = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("disconnect terminates stream")
        .expect("disconnect has a status")
        .expect_err("USB detach invalidates image session");
    assert_eq!(error.code(), tonic::Code::Aborted);
    assert!(images.next().await.is_none());
}

#[tokio::test]
async fn pairing_started_twice_reports_one_outcome() {
    let link = FakeLink::new();
    let plugged_in = Device {
        transport: Transport::Usb,
        ..device(true)
    };
    let mut harness = start_handler_with_links(plugged_in, None, Some(link.device.clone()), None);
    for _ in 0..2 {
        let (reply, started) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::StartPairing {
                timeout_ms: 1000,
                reply,
            })
            .await;
        started.await.unwrap().expect("the unit starts pairing");
        // Lets the watcher of this attempt start waiting.
        tokio::task::yield_now().await;
    }
    link.to_host
        .send(encode(&UnitMsg::PairingResult(PairingResult {
            result: Ok(BondedDevice {
                addr: [9; 6],
                name: DeviceName::from_str_lossy("dongle"),
            }),
        })))
        .await
        .expect("fake unit is running");
    loop {
        if let DeviceEventKind::PairingResult {
            success,
            paired_address,
            ..
        } = harness.next_device_event().await
        {
            assert!(success, "the replaced attempt reports nothing");
            assert_eq!(paired_address, [9; 6]);
            break;
        }
    }
}

#[tokio::test]
async fn pairing_is_refused_over_the_bluetooth_link_that_it_would_end() {
    let mut link = FakeLink::new();
    let harness = start_handler_with_links(device(true), None, Some(link.device.clone()), None);
    let (reply, started) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::StartPairing {
            timeout_ms: 1000,
            reply,
        })
        .await;
    let refused = started.await.unwrap();
    assert!(matches!(refused, Err(TaskError::NotConnected(_))));
    let mut requests = link.requests().into_iter();
    assert!(!requests.any(|request| matches!(request, Request::StartPairing(_))));
}

#[tokio::test]
async fn bond_requests_without_a_control_link_are_refused() {
    let harness = start_handler(Device {
        events_connected: true,
        ..device(false)
    });
    let (reply, answer) = oneshot::channel();
    harness.send(DeviceTaskMessage::ListBonds { reply }).await;
    let refused = answer.await.unwrap();
    assert!(matches!(refused, Err(TaskError::NotConnected(_))));
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::RemoveBond {
            bd_addr: [9; 6],
            reply,
        })
        .await;
    answer.await.unwrap().expect_err("no control link");
}

mod bonds {
    use super::*;
    use crate::device_tasks::messages::BondInfo;

    /// The events link keeps the handler's startup config read off the control link, which
    /// lists only `capabilities`.
    fn handler_with(link: &FakeLink) -> Harness {
        start_handler_with_links(
            Device {
                events_connected: true,
                ..device(true)
            },
            None,
            Some(link.device.clone()),
            Some(FakeLink::new().device),
        )
    }

    async fn list(harness: &Harness) -> Result<Vec<BondInfo>, TaskError> {
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::ListBonds { reply }).await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    async fn remove(harness: &Harness, bd_addr: [u8; 6]) -> Result<(), TaskError> {
        let (reply, answer) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::RemoveBond { bd_addr, reply })
            .await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    /// The requests the unit got that are not the handler's startup config reads.
    fn bond_requests(link: &mut FakeLink) -> Vec<Request> {
        link.requests()
            .into_iter()
            .filter(|request| !matches!(request, Request::ReadConfig(_)))
            .collect()
    }

    #[tokio::test]
    async fn bond_management_without_the_capability_sends_nothing_to_the_unit() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::default());
        let harness = handler_with(&link);
        list(&harness)
            .await
            .expect_err("bond management is not listed");
        remove(&harness, [1; 6])
            .await
            .expect_err("bond management is not listed");
        assert!(bond_requests(&mut link).is_empty());
    }

    #[tokio::test]
    async fn list_bonds_returns_the_units_slots() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::BOND_MANAGEMENT);
        let harness = handler_with(&link);
        let bonds = list(&harness).await.expect("listed");
        assert_eq!(
            bonds
                .iter()
                .map(|bond| (bond.bd_addr, bond.connected))
                .collect::<Vec<_>>(),
            fake_bonds().map(|slot| (slot.addr, slot.connected))
        );
        assert!(matches!(
            bond_requests(&mut link).as_slice(),
            [Request::ListBonds]
        ));
    }

    #[tokio::test]
    async fn remove_bond_sends_the_address() {
        let mut link = FakeLink::with_capabilities(false, Capabilities::BOND_MANAGEMENT);
        let harness = handler_with(&link);
        remove(&harness, [1, 2, 3, 4, 5, 6]).await.expect("removed");
        assert!(matches!(
            bond_requests(&mut link).as_slice(),
            [Request::RemoveBond(bond)] if bond.addr == [1, 2, 3, 4, 5, 6]
        ));
    }
}
