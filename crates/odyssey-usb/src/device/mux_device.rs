//! The dongle client: [`MuxDevice`] opens a dongle over USB, a simulated link or a relay
//! through another dongle, and routes what the dongle sends to its waiters and unit routes.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use backon::{ConstantBuilder, Retryable as _};
use nusb::DeviceInfo;
use odyssey_protocol::accessory::{Command, Event, Profile as AccessoryProfile, Reply};
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    BondRecord, BondedDevice, Channel, DONGLE_TX, DongleRequest, DongleResponse, DongleToHost,
    Hello, HostHello, HostMsg, HostToDongle, MAX_DEVICES, MAX_RELAYED_TRANSFER, MarkerOtaExchange,
    MarkerOtaReply, PairingError, PairingStart, Request as TrackerRequest, UpdateBondName, WireKey,
};
use odyssey_protocol::{DeviceName, List};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::{debug, trace};

use super::control_transfer::{QUICK_REQUEST_TIMEOUT, REQUEST_TIMEOUT};
use super::mux_accessory::AccessoryDispatcher;
use super::mux_transport::{MuxTransport, UnitRoutes, lock_routes};
use super::pairing::Pairing;
use super::request_table::RequestTable;
use super::session::{InterfaceGeneration, Session, interface_generation, judge};
use super::transport::{Incoming, Interest, TransferTx, Transport, encode, messages};
use super::usb_bulk_io::find_vendor_interface;
use crate::{Error, Result};

/// How many times `request_devices` asks before giving up.
const REQUEST_DEVICES_ATTEMPTS: usize = 3;
/// Pause between `request_devices` attempts.
const REQUEST_DEVICES_BACKOFF: Duration = Duration::from_millis(200);
/// How long `request_devices` waits for one answer.
const DEVICES_TIMEOUT: Duration = Duration::from_secs(1);
/// Device-list changes queued for their waiter.
const CHANGES_BUFFER: usize = 16;
const MAX_RELAY_DEPTH: usize = 4;
const RELAY_OVERHEAD: usize = DONGLE_TX - MAX_RELAYED_TRANSFER;
type Ancestors = heapless::Vec<[u8; 6], { MAX_RELAY_DEPTH - 1 }>;

/// Device addresses the dongle reports.
pub type DeviceSnapshot = heapless::Vec<[u8; 6], MAX_DEVICES>;

#[derive(Debug)]
struct MuxCore {
    requests: Arc<RequestTable<DongleResponse>>,
    request_tx: TransferTx,
    relay_tx: TransferTx,
    interest: Option<Arc<Interest>>,
    routes: Arc<UnitRoutes>,
    accessories: Arc<AccessoryDispatcher>,
    changes: tokio::sync::Mutex<mpsc::Receiver<DeviceSnapshot>>,
    pairing: Arc<Pairing>,
    hello: OnceLock<Hello>,
    cancel: CancellationToken,
    ancestors: Ancestors,
}

/// A dongle: its requests and events, and the relay that reaches the units behind it.
#[derive(Clone, Debug)]
pub struct MuxDevice {
    core: Arc<MuxCore>,
    _lifetime: Arc<DropGuard>,
}

#[derive(Debug, Clone)]
pub enum PairingEvent {
    Result(BondedDevice),
    /// Pairing ended without a bond.
    Failed(PairingError),
}

/// How long the dongle may take to answer `request`.
fn request_timeout(request: &DongleRequest) -> Duration {
    match request {
        DongleRequest::ListDevices => DEVICES_TIMEOUT,
        DongleRequest::Hello(_)
        | DongleRequest::SupportedEndpoints
        | DongleRequest::ListBonds
        | DongleRequest::ListAccessoryBonds
        | DongleRequest::StartPairing(_)
        | DongleRequest::CancelPairing => QUICK_REQUEST_TIMEOUT,
        DongleRequest::SubscribeDevices
        | DongleRequest::UnsubscribeDevices
        | DongleRequest::Accessory(_)
        // The rest write flash.
        | DongleRequest::AddBond(_)
        | DongleRequest::UpdateBondName(_)
        | DongleRequest::ClearBonds
        | DongleRequest::RemoveAccessoryBond(_) => REQUEST_TIMEOUT,
        DongleRequest::MarkerOta(_) => {
            Duration::from_millis(odyssey_protocol::accessory::REQUEST_TIMEOUT_MILLIS)
        }
    }
}

fn update_only_hello(hello: &Hello) -> bool {
    hello.protocol_compatibility() == std::cmp::Ordering::Less
}

fn update_only_request(request: &DongleRequest) -> bool {
    match request {
        DongleRequest::SupportedEndpoints
        | DongleRequest::ListDevices
        | DongleRequest::SubscribeDevices
        | DongleRequest::UnsubscribeDevices
        | DongleRequest::MarkerOta(_) => true,
        DongleRequest::Accessory(request) => matches!(
            request.command,
            Command::Capabilities()
                | Command::Scan { .. }
                | Command::Connect {
                    profile: AccessoryProfile::MarkerControlBoard,
                    enroll: false,
                    ..
                }
                | Command::Disconnect { .. }
        ),
        _ => false,
    }
}

fn update_only_tracker_transfer(transfer: &[u8]) -> bool {
    let mut found = false;
    for item in Reader::<HostMsg>::new(Channel::Control, transfer) {
        match item {
            Item::Message(HostMsg::Request {
                id,
                body: TrackerRequest::Hello(_) | TrackerRequest::Ota(_),
            }) if id != 0 => found = true,
            _ => return false,
        }
    }
    found
}

impl MuxDevice {
    /// Opens the dongle's vendor interface, reads its descriptor's protocol byte and, for a
    /// device of this generation, sends `Hello`.
    ///
    /// # Errors
    /// Returns USB open or endpoint errors, or a request error from `Hello`.
    pub async fn connect_usb(info: DeviceInfo) -> Result<Session<Self>> {
        let vendor = find_vendor_interface(&info)?;
        match interface_generation(vendor.protocol) {
            InterfaceGeneration::BelowFloor => return Ok(Session::UpdateRequired),
            InterfaceGeneration::Newer => {
                return Ok(Session::DesktopUpdateRequired);
            }
            InterfaceGeneration::Current => {}
        }
        let device = info.open().await?;
        let iface = device.claim_interface(vendor.number).await?;
        Self::open(MuxTransport::usb(iface)?, Ancestors::new()).await
    }

    /// Opens a simulated dongle over in-process channels of whole transfers, with the
    /// descriptor protocol byte the simulated device announces.
    ///
    /// # Errors
    /// Returns a request error from `Hello`.
    #[cfg(any(test, feature = "sim"))]
    pub async fn connect_simulated(
        interface_protocol: u8,
        outgoing: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<(Channel, Vec<u8>)>,
    ) -> Result<Session<Self>> {
        match interface_generation(interface_protocol) {
            InterfaceGeneration::BelowFloor => return Ok(Session::UpdateRequired),
            InterfaceGeneration::Newer => {
                return Ok(Session::DesktopUpdateRequired);
            }
            InterfaceGeneration::Current => {}
        }
        Self::open(
            MuxTransport::from_channels(outgoing, incoming),
            Ancestors::new(),
        )
        .await
    }

    /// Opens a downstream relay by link address. Reuse the returned handle for all its children.
    ///
    /// # Errors
    /// Returns an error for a relay loop, too deep a chain of relays, a parent that needs an
    /// update, or a peer that is not a dongle.
    pub async fn open_relay(&self, address: [u8; 6]) -> Result<Session<Self>> {
        if !self.hello().protocol_compatibility().is_eq() {
            return Err(Error::UpdateRequired);
        }
        let mut ancestors = self.core.ancestors.clone();
        ancestors
            .push(self.hello().serial)
            .map_err(|_full| Error::InvalidArgument("relay depth exceeded"))?;
        if ancestors.contains(&address) {
            return Err(Error::InvalidArgument("relay loop"));
        }
        let link = Transport::relay(self.clone(), address);
        let transport = MuxTransport {
            control: link.writer.clone(),
            control_limit: link.limit,
            bulk: link.writer,
            bulk_limit: link.limit,
            incoming: link.incoming,
            interest: None,
            cancel: link.cancel,
        };
        Self::open(transport, ancestors).await
    }

    pub(super) fn relay_limit(&self) -> usize {
        self.relay_tx_limit()
            .saturating_sub(RELAY_OVERHEAD)
            .min(MAX_RELAYED_TRANSFER)
    }

    /// Returns the largest message the relay link carries.
    ///
    /// A root dongle states the limit of the link that carried its `Hello` (EP0 on USB), while
    /// relays leave on bulk. A nested dongle answers on the same relayed link its relays use.
    fn relay_tx_limit(&self) -> usize {
        if self.core.ancestors.is_empty() {
            self.core.relay_tx.limit
        } else {
            self.core.relay_tx.limit.min(self.peer_limit())
        }
    }

    async fn open(transport: MuxTransport, ancestors: Ancestors) -> Result<Session<Self>> {
        let MuxTransport {
            control,
            control_limit,
            bulk,
            bulk_limit,
            incoming,
            interest,
            cancel,
        } = transport;
        let requests = Arc::new(RequestTable::new());
        let routes = Arc::new(UnitRoutes::default());
        let accessories = AccessoryDispatcher::new(cancel.clone());
        let (changes_tx, changes) = mpsc::channel(CHANGES_BUFFER);
        let pairing = Arc::new(Pairing::default());
        let core = Arc::new(MuxCore {
            requests: Arc::clone(&requests),
            request_tx: TransferTx {
                writer: control,
                limit: control_limit,
            },
            relay_tx: TransferTx {
                writer: bulk,
                limit: bulk_limit,
            },
            interest,
            routes: Arc::clone(&routes),
            accessories: Arc::clone(&accessories),
            changes: tokio::sync::Mutex::new(changes),
            pairing: Arc::clone(&pairing),
            hello: OnceLock::new(),
            cancel: cancel.clone(),
            ancestors,
        });
        tokio::spawn(dispatch(
            incoming,
            requests,
            routes,
            accessories,
            changes_tx,
            pairing,
            cancel.clone(),
        ));
        let device = Self {
            core,
            _lifetime: Arc::new(cancel.drop_guard()),
        };
        let hello = match device
            .request(DongleRequest::Hello(HostHello::CURRENT))
            .await?
        {
            DongleResponse::Hello(hello) => hello,
            other => return Err(Error::unexpected(&other)),
        };
        if hello.kind != odyssey_protocol::v1::DeviceKind::Dongle
            || device.core.ancestors.contains(&hello.serial)
        {
            return Err(Error::InvalidArgument("invalid relay identity"));
        }
        // Once only: `open` is the sole writer, before any clone exists.
        let _ = device.core.hello.set(hello.clone());
        Ok(judge(device, hello, true))
    }

    /// What the dongle reported in its `Hello`.
    ///
    /// # Panics
    /// Panics if the dongle never answered `Hello`, which cannot happen for a device obtained
    /// from a [`Session::Ready`].
    #[must_use]
    pub fn hello(&self) -> &Hello {
        self.core
            .hello
            .get()
            .expect("a MuxDevice is returned only after the dongle answered Hello")
    }

    fn peer_limit(&self) -> usize {
        self.core
            .hello
            .get()
            .map_or(usize::MAX, |hello| usize::from(hello.max_message))
    }

    /// Resolves once the link to the dongle has closed.
    pub async fn closed(&self) {
        self.core.cancel.cancelled().await;
    }

    /// Whether the link to the dongle has closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.core.cancel.is_cancelled()
    }

    pub(super) fn routes(&self) -> &Arc<UnitRoutes> {
        &self.core.routes
    }

    /// Asks the dongle which endpoints it supports. Firmware without the request returns `None`.
    ///
    /// # Errors
    /// Returns transport errors and unexpected replies.
    pub async fn supported_endpoints(&self) -> Result<Option<Vec<WireKey>>> {
        match self.request(DongleRequest::SupportedEndpoints).await {
            Ok(DongleResponse::SupportedEndpoints(keys)) => Ok(Some(keys.0.into_iter().collect())),
            Err(Error::Device(odyssey_protocol::v1::Error::Unsupported)) => Ok(None),
            Ok(other) => Err(Error::unexpected(&other)),
            Err(error) => Err(error),
        }
    }

    /// Sends `body` and waits for its response, [`request_timeout`] for both together.
    async fn request(&self, body: DongleRequest) -> Result<DongleResponse> {
        if self.core.hello.get().is_some_and(update_only_hello) && !update_only_request(&body) {
            return Err(Error::UpdateRequired);
        }
        let _poll = self.core.interest.as_ref().map(Interest::hold);
        let sender = self.core.request_tx.with_limit(self.peer_limit());
        self.core
            .requests
            .exchange(body.key(), request_timeout(&body), async |id| {
                sender.send(&HostToDongle::Request { id, body }).await
            })
            .await
    }

    async fn request_ok(&self, body: DongleRequest) -> Result<()> {
        match self.request(body).await? {
            DongleResponse::Ok => Ok(()),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Queues a transfer for the unit `unit` behind the dongle, only while its route is still
    /// owned by the caller's transport.
    ///
    /// Queueing and replacing a route use the same lock, so an old transport's cleanup can
    /// never land behind a new transport's request.
    pub(super) async fn send_relay(
        &self,
        unit: [u8; 6],
        transfer: &[u8],
        cancel: &CancellationToken,
    ) -> Result<()> {
        if self.core.hello.get().is_some_and(update_only_hello)
            && !update_only_tracker_transfer(transfer)
        {
            return Err(Error::UpdateRequired);
        }
        let bytes = heapless::Vec::<u8, MAX_RELAYED_TRANSFER>::from_slice(transfer).map_err(
            |_overlong| Error::InvalidArgument("transfer longer than a relayed transfer"),
        )?;
        let message = encode(
            &HostToDongle::Relay {
                unit,
                channel: Channel::Control,
                bytes: List(bytes),
            },
            self.relay_tx_limit(),
        )?;
        let permit = self
            .core
            .relay_tx
            .writer
            .reserve()
            .await
            .map_err(|_closed| Error::Closed)?;
        let _routes = lock_routes(&self.core.routes);
        if cancel.is_cancelled() {
            return Err(Error::Closed);
        }
        permit.send(message);
        Ok(())
    }

    /// Requests the connected units, retrying transient timeouts.
    ///
    /// # Errors
    /// Returns transport errors or [`Error::Timeout`] after the answer deadline.
    pub async fn request_devices(&self) -> Result<DeviceSnapshot> {
        (async || match self.request(DongleRequest::ListDevices).await? {
            DongleResponse::Devices(devices) => Ok(devices.0),
            other => Err(Error::unexpected(&other)),
        })
        .retry(
            ConstantBuilder::default()
                .with_delay(REQUEST_DEVICES_BACKOFF)
                .with_max_times(REQUEST_DEVICES_ATTEMPTS - 1),
        )
        .when(|error| matches!(error, Error::Timeout(_)))
        .await
    }

    /// Subscribes to device-list changes.
    ///
    /// After this the dongle reports every change of its connected units. Read the reports
    /// with [`Self::receive_snapshot`].
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn subscribe_device_list(&self) -> Result<()> {
        self.request_ok(DongleRequest::SubscribeDevices).await
    }

    /// Stops device-list notifications.
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn unsubscribe_device_list(&self) -> Result<()> {
        self.request_ok(DongleRequest::UnsubscribeDevices).await
    }

    /// Receives the next device-list change.
    ///
    /// # Errors
    /// Returns [`Error::Closed`] when the transport closes.
    pub async fn receive_snapshot(&self) -> Result<DeviceSnapshot> {
        self.core
            .changes
            .lock()
            .await
            .recv()
            .await
            .ok_or(Error::Closed)
    }

    /// Sends an accessory command and waits for its BLE completion.
    ///
    /// At most eight requests may be in flight.
    ///
    /// # Errors
    /// Returns [`Error::Accessory`] for a failed completion, plus transport and timeout errors.
    pub async fn accessory_request(&self, command: Command) -> Result<Reply> {
        self.core
            .accessories
            .request(command, |request| {
                self.request_ok(DongleRequest::Accessory(request))
            })
            .await
    }

    /// Writes one OTA frame to a connected marker and returns its status and frame limit.
    ///
    /// # Errors
    /// Returns a dongle refusal, transport error, or timeout.
    pub async fn marker_ota_exchange(&self, request: MarkerOtaExchange) -> Result<MarkerOtaReply> {
        match self.request(DongleRequest::MarkerOta(request)).await? {
            DongleResponse::MarkerOta(reply) => Ok(reply),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Subscribes to accessory events without blocking USB reads.
    ///
    /// Slow subscribers receive `RecvError::Lagged`.
    pub fn subscribe_accessory_events(&self) -> broadcast::Receiver<Event> {
        self.core.accessories.subscribe()
    }

    /// Starts pairing mode on the dongle for `timeout_ms` milliseconds. Once the dongle agrees, it
    /// starts over, and a running attempt ends for its waiters.
    ///
    /// The outcome follows; read it with [`Self::wait_pairing_event`].
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn start_pairing(&self, timeout_ms: u32) -> Result<()> {
        let request = self.request_ok(DongleRequest::StartPairing(PairingStart { timeout_ms }));
        self.core.pairing.start(timeout_ms, request).await
    }

    /// Cancels dongle pairing mode, which ends the running attempt.
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn cancel_pairing(&self) -> Result<()> {
        self.request_ok(DongleRequest::CancelPairing).await?;
        self.core.pairing.stopped().await;
        Ok(())
    }

    /// Waits for the outcome of the pairing started with [`Self::start_pairing`].
    ///
    /// # Errors
    /// Returns [`Error::PairingReplaced`] when pairing is started again, [`Error::Timeout`]
    /// when the dongle reports nothing long after the pairing time, and [`Error::Closed`]
    /// when the link closes.
    pub async fn wait_pairing_event(&self) -> Result<PairingEvent> {
        Ok(match self.core.pairing.outcome().await? {
            Ok(device) => PairingEvent::Result(device),
            Err(error) => PairingEvent::Failed(error),
        })
    }

    /// Clears stored dongle bonds. The dongle also stops pairing.
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn clear_bonds(&self) -> Result<()> {
        self.request_ok(DongleRequest::ClearBonds).await?;
        self.core.pairing.stopped().await;
        Ok(())
    }

    /// Lists stored dongle bonds.
    ///
    /// # Errors
    /// Returns transport or request errors.
    pub async fn list_bonds(&self) -> Result<Vec<BondedDevice>> {
        match self.request(DongleRequest::ListBonds).await? {
            DongleResponse::Bonds(bonds) => Ok(bonds.0.into_iter().collect()),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Lists the marker boards the dongle is paired with, the oldest pairing first. Firmware
    /// without the request returns `None`.
    ///
    /// # Errors
    /// Returns transport errors and unexpected replies.
    pub async fn list_accessory_bonds(&self) -> Result<Option<Vec<[u8; 6]>>> {
        match self.request(DongleRequest::ListAccessoryBonds).await {
            Ok(DongleResponse::AccessoryBonds(boards)) => Ok(Some(boards.0.into_iter().collect())),
            Err(Error::Device(odyssey_protocol::v1::Error::Unsupported)) => Ok(None),
            Ok(other) => Err(Error::unexpected(&other)),
            Err(error) => Err(error),
        }
    }

    /// Removes the pairing with the marker board at `address` and waits for the flash write.
    ///
    /// # Errors
    /// Returns [`Error::Device`] with `InvalidArgument` for a board the dongle isn't paired with,
    /// plus transport errors.
    pub async fn remove_accessory_bond(&self, address: [u8; 6]) -> Result<()> {
        self.request_ok(DongleRequest::RemoveAccessoryBond(address))
            .await
    }

    /// Updates the name of the bond identified by `unit`.
    ///
    /// # Errors
    /// Returns [`Error::Device`] with `InvalidArgument` for an unknown unit, plus transport errors.
    pub async fn update_bond_name(&self, unit: [u8; 6], name: DeviceName) -> Result<()> {
        self.request_ok(DongleRequest::UpdateBondName(UpdateBondName { unit, name }))
            .await
    }

    /// Adds a bond and waits for the flash write.
    ///
    /// # Errors
    /// Returns [`Error::Device`] with `Failed` when the store is full, plus transport errors.
    pub async fn add_bond(&self, bond: BondRecord) -> Result<()> {
        self.request_ok(DongleRequest::AddBond(bond)).await
    }
}

/// Routes every message the dongle sends until the link closes.
async fn dispatch(
    mut incoming: mpsc::Receiver<Incoming>,
    requests: Arc<RequestTable<DongleResponse>>,
    routes: Arc<UnitRoutes>,
    accessories: Arc<AccessoryDispatcher>,
    changes: mpsc::Sender<DeviceSnapshot>,
    pairing: Arc<Pairing>,
    cancel: CancellationToken,
) {
    'link: loop {
        let (channel, transfer) = tokio::select! {
            () = cancel.cancelled() => break,
            transfer = incoming.recv() => match transfer {
                Some(transfer) => transfer,
                None => break,
            },
        };
        for item in messages::<DongleToHost>(channel, &transfer, "mux", None) {
            let message = match item {
                Ok(message) => message,
                Err(id) => {
                    requests.reject_reply(id);
                    continue;
                }
            };
            match message {
                DongleToHost::Response { id, key, result } => {
                    if !requests.deliver(id, key, result) {
                        trace!("mux: answer for request {id} nobody waits on");
                    }
                }
                DongleToHost::DevicesChanged(devices) => {
                    tokio::select! {
                        () = cancel.cancelled() => break 'link,
                        _ = changes.send(devices.0) => {}
                    }
                }
                DongleToHost::PairingResult(result) => pairing.report(result),
                DongleToHost::AccessoryCompletion(completion) => accessories.complete(completion),
                DongleToHost::AccessoryEvent(event) => accessories.event(event),
                DongleToHost::Relay {
                    unit,
                    channel,
                    bytes,
                } => {
                    // A full replaced route must not pin the reader or keep the old
                    // transport's incoming stream open.
                    let route = lock_routes(&routes)
                        .get(&unit)
                        .map(|route| (route.sender.clone(), route.cancel.clone()));
                    let Some((sender, route_cancel)) = route else {
                        trace!("mux: no unit registered at {unit:02x?}");
                        continue;
                    };
                    tokio::select! {
                        biased;
                        () = route_cancel.cancelled() => {}
                        _ = sender.send((channel, bytes.0.to_vec())) => {}
                    }
                }
            }
        }
    }
    cancel.cancel();
    requests.close();
    pairing.close();
    accessories.close();
    for (_, route) in lock_routes(&routes).drain() {
        route.cancel.cancel();
    }
    debug!("mux dispatcher exits");
}

#[cfg(test)]
pub(super) mod test_dongle {
    use std::collections::HashMap;

    use odyssey_protocol::FirmwareVersion;
    use odyssey_protocol::v1::{Capabilities, DeviceKind, Error as WireError};

    use super::*;

    pub(in crate::device) struct Dongle {
        pub(in crate::device) requests: mpsc::Receiver<Vec<u8>>,
        pub(in crate::device) replies: mpsc::Sender<(Channel, Vec<u8>)>,
        pub(super) keys: HashMap<u16, WireKey>,
    }

    pub(in crate::device) fn dongle_hello() -> Hello {
        Hello::new(
            DeviceKind::Dongle,
            0x5212,
            [9; 6],
            FirmwareVersion::default(),
            Capabilities::default(),
            512,
        )
    }

    /// A connected dongle and the hand that plays it.
    pub(in crate::device) async fn dongle() -> (MuxDevice, Dongle) {
        let (outgoing, requests) = mpsc::channel(64);
        let (replies, incoming) = mpsc::channel(64);
        let mut dongle = Dongle {
            requests,
            replies,
            keys: HashMap::new(),
        };
        let connecting = tokio::spawn(MuxDevice::connect_simulated(
            odyssey_protocol::USB_INTERFACE_PROTOCOL,
            outgoing,
            incoming,
        ));
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::Hello(_)));
        dongle
            .answer(id, Ok(DongleResponse::Hello(dongle_hello())))
            .await;
        let Ok(Session::Ready { device, .. }) = connecting.await.unwrap() else {
            panic!("the dongle connects");
        };
        (device, dongle)
    }

    impl Dongle {
        pub(in crate::device) async fn message(&mut self) -> HostToDongle {
            let transfer = self.requests.recv().await.expect("the host sent a message");
            let Some(Item::Message(message)) =
                Reader::<HostToDongle>::new(Channel::Control, &transfer).next()
            else {
                panic!("unreadable transfer {transfer:?}");
            };
            message
        }

        pub(in crate::device) async fn request(&mut self) -> (u16, DongleRequest) {
            let HostToDongle::Request { id, body } = self.message().await else {
                panic!("expected a request");
            };
            self.keys.insert(id, body.key());
            (id, body)
        }

        pub(in crate::device) fn try_request(&mut self) -> Option<(u16, DongleRequest)> {
            let transfer = self.requests.try_recv().ok()?;
            let Some(Item::Message(HostToDongle::Request { id, body })) =
                Reader::<HostToDongle>::new(Channel::Control, &transfer).next()
            else {
                panic!("expected a request");
            };
            Some((id, body))
        }

        pub(in crate::device) async fn send(&self, message: &DongleToHost) {
            let channel = match message {
                DongleToHost::Relay { channel, .. } => *channel,
                _ => Channel::Control,
            };
            self.replies
                .send((channel, encode(message, 512).expect("fits")))
                .await
                .expect("the host listens");
        }

        pub(in crate::device) async fn answer(
            &mut self,
            id: u16,
            result: Result<DongleResponse, WireError>,
        ) {
            let key = self.keys.remove(&id).expect("request was received");
            self.send(&DongleToHost::Response { id, key, result }).await;
        }

        pub(in crate::device) async fn ok(&mut self, id: u16) {
            self.answer(id, Ok(DongleResponse::Ok)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use odyssey_protocol::v1::PairingResult as WirePairingResult;
    use odyssey_protocol::v1::rpc::{HELLO_KEY, OTA_KEY};

    use super::test_dongle::{dongle, dongle_hello};
    use super::*;
    use crate::device::vm_device::VmDevice;

    #[test]
    fn update_only_relay_accepts_tracker_handshake_and_ota_only() {
        fn transfer(request: TrackerRequest) -> Vec<u8> {
            let mut bytes = [0; 256];
            let mut writer = odyssey_protocol::v1::frame::Writer::new(&mut bytes, 256);
            writer
                .push(&HostMsg::Request {
                    id: 1,
                    body: request,
                })
                .unwrap();
            writer.finish().to_vec()
        }

        assert!(update_only_tracker_transfer(&transfer(
            TrackerRequest::Hello(HostHello::CURRENT)
        )));
        assert!(update_only_tracker_transfer(&transfer(
            TrackerRequest::Ota(List::default())
        )));
        assert!(!update_only_tracker_transfer(&transfer(
            TrackerRequest::PowerOff
        )));
    }

    #[tokio::test]
    async fn the_interface_protocol_decides_before_any_message_is_sent() {
        let current = odyssey_protocol::USB_INTERFACE_PROTOCOL;
        for protocol in (0..current).chain([current + 1]) {
            let (outgoing, mut requests) = mpsc::channel(8);
            let (_replies, incoming) = mpsc::channel(8);
            let session = MuxDevice::connect_simulated(protocol, outgoing, incoming)
                .await
                .unwrap();
            assert!(
                if protocol < current {
                    matches!(session, Session::UpdateRequired)
                } else {
                    matches!(session, Session::DesktopUpdateRequired)
                },
                "{session:?}"
            );
            requests.try_recv().unwrap_err();
        }
    }

    #[tokio::test]
    async fn an_older_dongle_allows_discovery_and_marker_ota_but_blocks_normal_control() {
        let (outgoing, requests) = mpsc::channel(8);
        let (replies, incoming) = mpsc::channel(8);
        let mut dongle = test_dongle::Dongle {
            requests,
            replies,
            keys: HashMap::new(),
        };
        let connecting = tokio::spawn(MuxDevice::connect_simulated(
            odyssey_protocol::USB_INTERFACE_PROTOCOL,
            outgoing,
            incoming,
        ));
        let (id, _) = dongle.request().await;
        let mut older = dongle_hello();
        older.protocol = [0, 5, 0];
        older.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
        dongle.answer(id, Ok(DongleResponse::Hello(older))).await;
        let Ok(Session::UpdateOnly { device, .. }) = connecting.await.unwrap() else {
            panic!("dongle exposes OTA-only relay session");
        };

        let listing = tokio::spawn({
            let device = device.clone();
            async move { device.request_devices().await }
        });
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::ListDevices));
        dongle
            .answer(id, Ok(DongleResponse::Devices(List::default())))
            .await;
        assert!(listing.await.unwrap().unwrap().is_empty());
        let subscribing = tokio::spawn({
            let device = device.clone();
            async move { device.subscribe_device_list().await }
        });
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::SubscribeDevices));
        dongle.ok(id).await;
        subscribing.await.unwrap().unwrap();
        let mut changed = List::default();
        changed.0.push([9; 6]).unwrap();
        dongle.send(&DongleToHost::DevicesChanged(changed)).await;
        assert_eq!(
            device.receive_snapshot().await.unwrap().as_slice(),
            &[[9; 6]]
        );
        let marker_ota = tokio::spawn({
            let mut frame = List::default();
            frame.0.push(0).unwrap();
            let device = device.clone();
            async move {
                device
                    .marker_ota_exchange(MarkerOtaExchange {
                        address: [7; 6],
                        frame,
                    })
                    .await
            }
        });
        let (id, body) = tokio::time::timeout(Duration::from_secs(1), dongle.request())
            .await
            .expect("update-only link sends marker OTA");
        assert!(matches!(body, DongleRequest::MarkerOta(request)
            if request.address == [7; 6] && request.frame[..] == [0]));
        let reply = MarkerOtaReply {
            status: Some([0x42; odyssey_protocol::ota::STATUS_LEN]),
            max_frame: 20,
            firmware_version: "0.1.4-nightly.20261210.t103752.gf6829a8826cc"
                .parse()
                .expect("fits"),
        };
        dongle
            .answer(id, Ok(DongleResponse::MarkerOta(reply.clone())))
            .await;
        assert_eq!(marker_ota.await.unwrap().unwrap(), reply);
        assert!(matches!(
            device.start_pairing(100).await,
            Err(Error::UpdateRequired)
        ));
        assert!(dongle.try_request().is_none());
    }
    #[tokio::test]
    async fn a_dongle_that_only_speaks_a_newer_minor_needs_a_desktop_update() {
        let (outgoing, requests) = mpsc::channel(8);
        let (replies, incoming) = mpsc::channel(8);
        let mut dongle = test_dongle::Dongle {
            requests,
            replies,
            keys: HashMap::new(),
        };
        let connecting = tokio::spawn(MuxDevice::connect_simulated(
            odyssey_protocol::USB_INTERFACE_PROTOCOL,
            outgoing,
            incoming,
        ));
        let (id, _) = dongle.request().await;
        let mut newer = dongle_hello();
        newer.protocol[1] += 1;
        dongle.answer(id, Ok(DongleResponse::Hello(newer))).await;
        assert!(matches!(
            connecting.await.unwrap(),
            Ok(Session::DesktopUpdateRequired)
        ));
    }

    #[tokio::test]
    async fn a_dongle_lists_its_marker_boards_unless_its_firmware_is_older() {
        use odyssey_protocol::v1::Error as WireError;

        let (device, mut dongle) = dongle().await;
        let boards = [[1; 6], [2; 6]];
        let mut listed = List::default();
        listed.0.extend_from_slice(&boards).unwrap();
        for (answer, expected) in [
            (
                Ok(DongleResponse::AccessoryBonds(listed)),
                Some(boards.to_vec()),
            ),
            (Err(WireError::Unsupported), None),
        ] {
            let listing = tokio::spawn({
                let device = device.clone();
                async move { device.list_accessory_bonds().await }
            });
            let (id, body) = dongle.request().await;
            assert!(matches!(body, DongleRequest::ListAccessoryBonds));
            dongle.answer(id, answer).await;
            assert_eq!(listing.await.unwrap().unwrap(), expected);
        }

        let removing = tokio::spawn(async move { device.remove_accessory_bond([2; 6]).await });
        let (id, body) = dongle.request().await;
        assert!(matches!(
            body,
            DongleRequest::RemoveAccessoryBond([2, 2, 2, 2, 2, 2])
        ));
        dongle.ok(id).await;
        removing.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn the_device_list_is_a_request_and_changes_arrive_as_events() {
        let (device, mut dongle) = dongle().await;
        let listing = tokio::spawn({
            let device = device.clone();
            async move { device.request_devices().await }
        });
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::ListDevices));
        let mut units = List::default();
        units.0.push([1; 6]).unwrap();
        dongle.answer(id, Ok(DongleResponse::Devices(units))).await;
        assert_eq!(listing.await.unwrap().unwrap().as_slice(), &[[1; 6]]);

        let mut changed = List::default();
        changed.0.push([2; 6]).unwrap();
        dongle.send(&DongleToHost::DevicesChanged(changed)).await;
        assert_eq!(
            device.receive_snapshot().await.unwrap().as_slice(),
            &[[2; 6]]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn requests_time_out_when_the_dongle_stops_reading() {
        let (device, _dongle) = dongle().await;
        // One more than the queue to the dongle holds.
        for _ in 0..=64 {
            let answer = tokio::time::timeout(2 * QUICK_REQUEST_TIMEOUT, device.list_bonds())
                .await
                .expect("the request ends on its own");
            assert!(matches!(answer, Err(Error::Timeout(QUICK_REQUEST_TIMEOUT))));
        }
    }

    /// Starts pairing, which the dongle must hear about and acknowledges.
    async fn start_pairing(device: &MuxDevice, dongle: &mut test_dongle::Dongle) {
        let starting = tokio::spawn({
            let device = device.clone();
            async move { device.start_pairing(500).await }
        });
        let (id, body) = tokio::time::timeout(Duration::from_secs(1), dongle.request())
            .await
            .expect("the request reaches the dongle at once");
        assert!(matches!(body, DongleRequest::StartPairing(start) if start.timeout_ms == 500));
        dongle.ok(id).await;
        starting.await.unwrap().unwrap();
    }

    fn wait_for_pairing(device: &MuxDevice) -> tokio::task::JoinHandle<Result<PairingEvent>> {
        let device = device.clone();
        tokio::spawn(async move { device.wait_pairing_event().await })
    }

    fn bonded_unit() -> BondedDevice {
        BondedDevice {
            addr: [3; 6],
            name: DeviceName::from_str_lossy("unit"),
        }
    }

    async fn report_pairing(
        dongle: &test_dongle::Dongle,
        result: std::result::Result<BondedDevice, PairingError>,
    ) {
        dongle
            .send(&DongleToHost::PairingResult(WirePairingResult { result }))
            .await;
    }

    #[tokio::test]
    async fn a_pairing_result_waits_for_its_reader_and_names_the_failure() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        report_pairing(&dongle, Ok(bonded_unit())).await;
        assert!(
            matches!(device.wait_pairing_event().await, Ok(PairingEvent::Result(found)) if found == bonded_unit())
        );
        start_pairing(&device, &mut dongle).await;
        report_pairing(&dongle, Err(PairingError::Timeout)).await;
        assert!(matches!(
            device.wait_pairing_event().await,
            Ok(PairingEvent::Failed(PairingError::Timeout))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn pairing_can_start_again_while_someone_waits_for_the_last_attempt() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let first = wait_for_pairing(&device);
        tokio::task::yield_now().await;
        start_pairing(&device, &mut dongle).await;
        assert!(matches!(first.await.unwrap(), Err(Error::PairingReplaced)));
        let second = wait_for_pairing(&device);
        report_pairing(&dongle, Ok(bonded_unit())).await;
        assert!(
            matches!(second.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_attempt_goes_on_when_the_dongle_refuses_to_start_again() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let first = wait_for_pairing(&device);
        let restarting = tokio::spawn({
            let device = device.clone();
            async move { device.start_pairing(500).await }
        });
        let (id, _) = dongle.request().await;
        dongle
            .answer(id, Err(odyssey_protocol::v1::Error::Failed))
            .await;
        assert!(restarting.await.unwrap().is_err());
        report_pairing(&dongle, Ok(bonded_unit())).await;
        assert!(
            matches!(first.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_reaches_the_first_waiter_when_the_answer_to_a_restart_is_lost() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let first = wait_for_pairing(&device);
        let restarting = tokio::spawn({
            let device = device.clone();
            async move { device.start_pairing(500).await }
        });
        dongle.request().await;
        report_pairing(&dongle, Ok(bonded_unit())).await;
        assert!(matches!(restarting.await.unwrap(), Err(Error::Timeout(_))));
        assert!(
            matches!(first.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancel_ends_the_attempt_even_if_the_dongle_reports_nothing() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let waiting = wait_for_pairing(&device);
        let cancelling = tokio::spawn({
            let device = device.clone();
            async move { device.cancel_pairing().await }
        });
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::CancelPairing));
        dongle.ok(id).await;
        cancelling.await.unwrap().unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(1), waiting).await;
        assert!(
            matches!(
                ended,
                Ok(Ok(Ok(PairingEvent::Failed(PairingError::Cancelled))))
            ),
            "{ended:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_cancel_report_does_not_end_the_next_attempt() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let restarting = tokio::spawn({
            let device = device.clone();
            async move {
                device.cancel_pairing().await?;
                device.start_pairing(500).await
            }
        });
        let (id, _) = dongle.request().await;
        dongle.ok(id).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        report_pairing(&dongle, Err(PairingError::Cancelled)).await;
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::StartPairing(_)));
        dongle.ok(id).await;
        restarting.await.unwrap().unwrap();
        report_pairing(&dongle, Ok(bonded_unit())).await;
        assert!(matches!(
            device.wait_pairing_event().await,
            Ok(PairingEvent::Result(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn the_pairing_wait_covers_a_tracker_found_at_the_last_moment() {
        const TIMEOUT_MS: u32 = 300_000;
        let (device, mut dongle) = dongle().await;
        let starting = tokio::spawn({
            let device = device.clone();
            async move { device.start_pairing(TIMEOUT_MS).await }
        });
        let (id, _) = dongle.request().await;
        dongle.ok(id).await;
        starting.await.unwrap().unwrap();

        let waiting = wait_for_pairing(&device);
        let bonding = Duration::from_secs(20);
        tokio::time::sleep(Duration::from_millis(TIMEOUT_MS.into()) + bonding).await;
        assert!(!waiting.is_finished(), "the tracker can still bond");
        let ended = tokio::time::timeout(Duration::from_secs(15), waiting).await;
        assert!(matches!(ended, Ok(Ok(Err(Error::Timeout(_))))), "{ended:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_dongle_ends_the_pairing_wait() {
        let (device, mut dongle) = dongle().await;
        start_pairing(&device, &mut dongle).await;
        let waiting = wait_for_pairing(&device);
        tokio::task::yield_now().await;
        drop(dongle);
        let ended = tokio::time::timeout(Duration::from_secs(1), waiting).await;
        assert!(matches!(ended, Ok(Ok(Err(Error::Closed)))), "{ended:?}");
    }

    #[tokio::test]
    async fn a_unit_behind_the_dongle_is_reached_through_relay_frames() {
        let (device, mut dongle) = dongle().await;
        let unit = [7; 6];
        let opening = tokio::spawn({
            let device = device.clone();
            async move { VmDevice::open_via_mux(device, unit).await }
        });
        let HostToDongle::Relay {
            unit: relayed,
            channel,
            bytes,
        } = dongle.message().await
        else {
            panic!("expected a relayed transfer");
        };
        assert_eq!((relayed, channel), (unit, Channel::Control));
        let mut unit_hello = dongle_hello();
        unit_hello.kind = odyssey_protocol::v1::DeviceKind::Tracker;
        unit_hello.max_message = 251;
        // The relayed bytes are a transfer of the unit's own protocol.
        let Some(Item::Message(HostMsg::Request {
            id,
            body: odyssey_protocol::v1::Request::Hello(_),
        })) = Reader::<HostMsg>::new(Channel::Control, &bytes).next()
        else {
            panic!("the first relayed message is Hello");
        };
        let answer = encode(
            &odyssey_protocol::v1::UnitMsg::Response {
                id,
                key: HELLO_KEY,
                result: Ok(odyssey_protocol::v1::Response::Hello(unit_hello)),
            },
            251,
        )
        .unwrap();
        dongle
            .send(&DongleToHost::Relay {
                unit,
                channel: Channel::Control,
                bytes: List(heapless::Vec::from_slice(&answer).unwrap()),
            })
            .await;
        let Ok(Session::Ready {
            device: unit_device,
            ..
        }) = opening.await.unwrap()
        else {
            panic!("the unit answers through the relay");
        };
        assert_eq!(unit_device.hello().max_message, 251);
    }

    #[tokio::test]
    async fn an_older_tracker_answers_ota_query_through_the_dongle() {
        let (device, mut dongle) = dongle().await;
        let unit = [8; 6];
        let opening = tokio::spawn({
            let device = device.clone();
            async move { VmDevice::open_via_mux(device, unit).await }
        });
        let HostToDongle::Relay { bytes, .. } = dongle.message().await else {
            panic!("expected relayed tracker Hello");
        };
        let Some(Item::Message(HostMsg::Request {
            id,
            body: TrackerRequest::Hello(_),
        })) = Reader::<HostMsg>::new(Channel::Control, &bytes).next()
        else {
            panic!("expected tracker Hello request");
        };
        let mut hello = dongle_hello();
        hello.kind = odyssey_protocol::v1::DeviceKind::Tracker;
        hello.protocol = [0, 5, 0];
        hello.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
        let answer = encode(
            &odyssey_protocol::v1::UnitMsg::Response {
                id,
                key: HELLO_KEY,
                result: Ok(odyssey_protocol::v1::Response::Hello(hello)),
            },
            251,
        )
        .unwrap();
        dongle
            .send(&DongleToHost::Relay {
                unit,
                channel: Channel::Control,
                bytes: List(heapless::Vec::from_slice(&answer).unwrap()),
            })
            .await;
        let Ok(Session::UpdateOnly {
            device: tracker, ..
        }) = opening.await.unwrap()
        else {
            panic!("older tracker exposes OTA-only session");
        };

        let exchange = tokio::spawn({
            let tracker = tracker.clone();
            async move {
                tracker
                    .ota_exchange(&odyssey_protocol::ota::QUERY_FRAME)
                    .await
            }
        });
        let HostToDongle::Relay { bytes, .. } = dongle.message().await else {
            panic!("expected relayed OTA query");
        };
        let Some(Item::Message(HostMsg::Request {
            id,
            body: TrackerRequest::Ota(_),
        })) = Reader::<HostMsg>::new(Channel::Control, &bytes).next()
        else {
            panic!("expected OTA request");
        };
        let mut status = [0; odyssey_protocol::ota::STATUS_LEN];
        status[0] = odyssey_protocol::OTA_PROTOCOL_REVISION;
        let answer = encode(
            &odyssey_protocol::v1::UnitMsg::Response {
                id,
                key: OTA_KEY,
                result: Ok(odyssey_protocol::v1::Response::Ota(status)),
            },
            251,
        )
        .unwrap();
        dongle
            .send(&DongleToHost::Relay {
                unit,
                channel: Channel::Control,
                bytes: List(heapless::Vec::from_slice(&answer).unwrap()),
            })
            .await;
        assert_eq!(exchange.await.unwrap().unwrap(), status);
        assert!(matches!(tracker.reboot().await, Err(Error::UpdateRequired)));
        assert!(dongle.try_request().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_unit_that_never_answers_through_the_relay_must_update_over_usb() {
        let (device, mut dongle) = dongle().await;
        let opening = tokio::spawn(VmDevice::open_via_mux(device, [8; 6]));
        dongle.message().await;
        assert!(matches!(opening.await.unwrap(), Err(Error::ConnectOverUsb)));
    }
}
