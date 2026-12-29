//! The handler's message loop, driven without hardware: a handler with no connections
//! still serves every message that does not need a device, and in-process fake links
//! stand in for USB and BLE where a test needs reports to flow.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_protocol::ImpactReport;
use odyssey_protocol::image::{ImageCommand, ImageStatus, ImageStatusCode};
use odyssey_protocol::v1::frame::{Item, Reader, Writer};
use odyssey_protocol::v1::{
    Capabilities, Channel, DeviceKind, Error as WireError, Hello, HostMsg, Request, Response,
    Stream, StreamAction, TrackingExposure, TransportMode, UnitMsg,
};
use odyssey_usb::device::VmDevice;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::{DeviceConnections, DeviceHandler, DeviceHandlerInit};
use crate::device_tasks::context::{
    Calibrations, DeviceTaskContext, SavedSettings, ScreenCalibrations,
};
use crate::device_tasks::messages::{DeviceTaskMessage, Message, Reply, TaskError};
use crate::device_tasks::sensor_streams::STREAMS_RETRY_INTERVAL;
use crate::device_tasks::transport_selection::TransportSelection;
use crate::screen_group_store::ScreenGroupStore;

mod firmware;
mod images;
mod links;
mod pairing;
mod screen_groups;
mod zero;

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
