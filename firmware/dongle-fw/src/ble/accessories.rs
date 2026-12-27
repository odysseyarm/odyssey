//! Accessory links own separate slots. Tracker queues and reconnect policy stay independent.
//!
//! Marker OTA control frames use write/read. Data writes and their notifications travel
//! separately so the host can keep several writes in flight.
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use odyssey_protocol::accessory::{
    self as wire, ACCESSORY_CAPACITY, Command, Completion, Error, Event, Profile, Reply, Request,
};
use odyssey_protocol::marker_control;
use odyssey_protocol::v1::rpc::WireKey;
use odyssey_protocol::v1::{
    DongleResponse, DongleToHost, Error as WireError, MarkerOtaExchange, MarkerOtaReply,
};
use trouble_host::prelude::{
    Address, BdAddr, BleHostError, Characteristic, ConnectConfig, Connection, ConnectionEvent,
    GattClient, RequestedConnParams, ScanConfig, ServiceHandle, Stack, Uuid,
};

use super::central::ACCESSORY_INTERVAL;
use crate::host::Link;
use crate::usb;

static SCANNING: AtomicBool = AtomicBool::new(false);
struct Queued<T> {
    request: T,
    received: Instant,
    generation: u32,
}
static REQUESTS: Channel<ThreadModeRawMutex, Queued<Request>, { wire::MAX_PENDING_REQUESTS }> =
    Channel::new();
const DISCOVERY_CAPACITY: usize = 24;

#[derive(Clone, Copy)]
struct Peer {
    address: Address,
    profile: Profile,
}
static PEERS: Mutex<ThreadModeRawMutex, RefCell<heapless::Vec<Peer, DISCOVERY_CAPACITY>>> =
    Mutex::new(RefCell::new(heapless::Vec::new()));

#[derive(Clone, Copy)]
struct Session {
    address: [u8; 6],
    profile: Profile,
    connected: bool,
    closing: bool,
    disconnect: Option<(u32, u32)>,
}
static SESSIONS: Mutex<ThreadModeRawMutex, RefCell<[Option<Session>; ACCESSORY_CAPACITY]>> =
    Mutex::new(RefCell::new([None; ACCESSORY_CAPACITY]));
static STOP: [Signal<ThreadModeRawMutex, ()>; ACCESSORY_CAPACITY] =
    [const { Signal::new() }; ACCESSORY_CAPACITY];
static COMMANDS: [Channel<ThreadModeRawMutex, Queued<MarkerCommand>, 2>; ACCESSORY_CAPACITY] =
    [const { Channel::new() }; ACCESSORY_CAPACITY];

#[expect(
    clippy::large_enum_variant,
    reason = "OTA frames stay inline for no-alloc firmware"
)]
enum MarkerCommand {
    Control(Request),
    Ota(OtaReply, MarkerOtaExchange),
}

#[derive(Clone, Copy)]
struct OtaReply {
    link: Link,
    id: u16,
    key: WireKey,
}

impl OtaReply {
    async fn send(self, result: Result<MarkerOtaReply, WireError>, generation: u32) {
        let result = result.map(DongleResponse::MarkerOta);
        match self.link {
            Link::Bulk => {
                send(
                    DongleToHost::Response {
                        id: self.id,
                        key: self.key,
                        result,
                    },
                    generation,
                )
                .await;
            }
            Link::Ep0 { .. } => self.link.reply(self.id, self.key, result),
        }
    }
}

#[derive(Clone, Copy)]
enum Pending {
    Control(u32),
    Ota(OtaReply),
}

impl Pending {
    async fn disconnected(self, generation: u32) {
        match self {
            Self::Control(id) => complete(id, Err(Error::Disconnected), generation).await,
            Self::Ota(reply) => reply.send(Err(WireError::Failed), generation).await,
        }
    }
}

impl MarkerCommand {
    fn pending(&self) -> Pending {
        match self {
            Self::Control(request) => Pending::Control(request.id),
            Self::Ota(reply, _) => Pending::Ota(*reply),
        }
    }
}

pub(crate) fn host_address(address: BdAddr) -> [u8; 6] {
    let mut bytes = address.into_inner();
    bytes.reverse();
    bytes
}

fn reserve(
    sessions: &mut [Option<Session>; ACCESSORY_CAPACITY],
    address: [u8; 6],
    profile: Profile,
) -> Result<usize, Error> {
    if sessions.iter().flatten().any(|s| s.address == address) {
        return Err(Error::Busy);
    }
    let slot = sessions
        .iter()
        .position(Option::is_none)
        .ok_or(Error::Capacity)?;
    sessions[slot] = Some(Session {
        address,
        profile,
        connected: false,
        closing: false,
        disconnect: None,
    });
    Ok(slot)
}

fn advertised_profile(data: &[u8]) -> Option<Profile> {
    let mut rest = data;
    while let Some((&len, bytes)) = rest.split_first() {
        let len = len as usize;
        if len == 0 || len > bytes.len() {
            break;
        }
        let (field, next) = bytes.split_at(len);
        rest = next;
        if matches!(field[0], 0x06 | 0x07 | 0x21) {
            let values = if field[0] == 0x21 {
                &field[1..field.len().min(17)]
            } else {
                &field[1..]
            };
            for value in values.chunks_exact(16) {
                for profile in [
                    Profile::MarkerControlBoard,
                    Profile::DryFireMag,
                    Profile::MantisX,
                ] {
                    let mut uuid = profile.service_uuid();
                    uuid.reverse();
                    if value == uuid {
                        return Some(profile);
                    }
                }
            }
        }
    }
    let name = super::central::extract_local_name(data);
    let name = name.as_bytes();
    if name
        .get(..6)
        .is_some_and(|n| n.eq_ignore_ascii_case(b"mantis"))
    {
        Some(Profile::MantisX)
    } else if name
        .windows(10)
        .any(|n| n.eq_ignore_ascii_case(b"dryfiremag"))
    {
        Some(Profile::DryFireMag)
    } else if name.starts_with(b"Odyssey Marker") {
        Some(Profile::MarkerControlBoard)
    } else {
        None
    }
}

fn advertised_pairing_window(data: &[u8]) -> Option<u8> {
    let mut rest = data;
    let mut uuid = marker_control::SERVICE_UUID;
    uuid.reverse();
    while let Some((&len, bytes)) = rest.split_first() {
        let len = usize::from(len);
        if len == 0 || len > bytes.len() {
            return None;
        }
        let (field, next) = bytes.split_at(len);
        rest = next;
        if field[0] == 0x21 && field.get(1..17) == Some(uuid.as_slice()) {
            return marker_control::parse_pairing_state(&field[17..]);
        }
    }
    None
}

pub(crate) fn advertisement(address: Address, data: &[u8]) {
    let Some(profile) = advertised_profile(data) else {
        return;
    };
    PEERS.lock(|peers| {
        let mut peers = peers.borrow_mut();
        if let Some(peer) = peers.iter_mut().find(|p| p.address.addr == address.addr) {
            *peer = Peer { address, profile };
        } else {
            if peers.is_full() {
                peers.remove(0);
            }
            let _ = peers.push(Peer { address, profile });
        }
    });
    if SCANNING.load(Ordering::Acquire) {
        let name = super::central::extract_local_name(data);
        let mut bytes = heapless::Vec::new();
        let _ = bytes.extend_from_slice(name.as_bytes());
        event(Event::Discovered {
            address: host_address(address.addr),
            profile,
            name: bytes.into(),
        });
        if profile == Profile::MarkerControlBoard {
            if let Some(seconds_remaining) = advertised_pairing_window(data) {
                event(Event::PairingWindow {
                    address: host_address(address.addr),
                    seconds_remaining,
                });
            }
        }
    }
}

fn event(value: Event) {
    if crate::HOST_RESPONSES
        .try_send(DongleToHost::AccessoryEvent(value))
        .is_err()
    {
        // Discovery may be dropped. Data loss is surfaced for notification sessions below.
    }
}

async fn complete(id: u32, result: Result<Reply, Error>, generation: u32) {
    send(
        DongleToHost::AccessoryCompletion(Completion { id, result }),
        generation,
    )
    .await;
}

async fn send(mut message: DongleToHost, generation: u32) {
    while usb::generation() == generation {
        match crate::HOST_RESPONSES.try_send(message) {
            Ok(()) => return,
            Err(embassy_sync::channel::TrySendError::Full(returned)) => message = returned,
        }
        embassy_time::Timer::after_millis(5).await;
    }
}

/// The request queue is full.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QueueFull;

/// Queues `request` for the dispatcher. Its result arrives later as an `AccessoryCompletion`.
pub(crate) fn submit(request: Request) -> Result<(), QueueFull> {
    REQUESTS
        .try_send(Queued {
            request,
            received: Instant::now(),
            generation: usb::generation(),
        })
        .map_err(|_| QueueFull)
}

pub(crate) fn submit_marker_ota(
    link: Link,
    id: u16,
    key: WireKey,
    request: MarkerOtaExchange,
) -> Result<(), WireError> {
    queue_marker_command(
        request.address,
        Queued {
            request: MarkerCommand::Ota(OtaReply { link, id, key }, request),
            received: Instant::now(),
            generation: usb::generation(),
        },
    )
    .map_err(|error| match error {
        Error::Busy => WireError::Busy,
        Error::InvalidProfile | Error::NotConnected => WireError::InvalidArgument,
        _ => WireError::Failed,
    })
}

fn queue_marker_command(address: [u8; 6], queued: Queued<MarkerCommand>) -> Result<(), Error> {
    let slot = SESSIONS.lock(|sessions| {
        sessions
            .borrow()
            .iter()
            .enumerate()
            .find_map(|(i, session)| {
                session
                    .filter(|session| session.address == address)
                    .map(|session| (i, session))
            })
    });
    match slot {
        Some((_, session)) if session.profile != Profile::MarkerControlBoard => {
            Err(Error::InvalidProfile)
        }
        Some((i, session))
            if session.connected && !session.closing && session.disconnect.is_none() =>
        {
            COMMANDS[i].try_send(queued).map_err(|_| Error::Busy)
        }
        _ => Err(Error::NotConnected),
    }
}

/// Stops every session and drops the requests of the host that is gone.
pub(crate) fn usb_lost() {
    SCANNING.store(false, Ordering::Release);
    REQUESTS.clear();
    SESSIONS.lock(|sessions| {
        for session in sessions.borrow_mut().iter_mut().flatten() {
            session.closing = true;
            session.disconnect = None;
        }
    });
    for (i, stop) in STOP.iter().enumerate() {
        COMMANDS[i].clear();
        stop.signal(());
    }
}

#[embassy_executor::task]
pub async fn dispatcher(
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
    settings: &'static crate::storage::Settings,
    trackers: &'static super::central::ActiveConnections,
    spawner: embassy_executor::Spawner,
) {
    loop {
        let queued = REQUESTS.receive().await;
        let Queued {
            request,
            generation,
            ..
        } = queued;
        if usb::generation() != generation {
            continue;
        }
        if queued.received.elapsed() > Duration::from_millis(wire::REQUEST_TIMEOUT_MILLIS) {
            complete(request.id, Err(Error::Timeout), generation).await;
            continue;
        }
        let result = match request.command {
            Command::Capabilities() => {
                let (connected, connecting) = SESSIONS.lock(|s| {
                    let s = s.borrow();
                    (
                        s.iter().flatten().filter(|s| s.connected).count(),
                        s.iter()
                            .flatten()
                            .filter(|s| !s.connected && !s.closing)
                            .count(),
                    )
                });
                Ok(Reply::Capabilities(wire::Capabilities {
                    total_capacity: wire::TOTAL_CAPACITY as u8,
                    tracker_capacity: odyssey_protocol::v1::MAX_DEVICES as u8,
                    accessory_capacity: ACCESSORY_CAPACITY as u8,
                    connected_trackers: trackers.get_all().await.len() as u8,
                    connected_accessories: connected as u8,
                    connecting_accessories: connecting as u8,
                }))
            }
            Command::Scan { enabled } => {
                // The background scanner owns the controller's scan sessions. This flag only
                // controls whether accessory advertisements are reported to the host.
                SCANNING.store(enabled, Ordering::Release);
                if enabled {
                    PEERS.lock(|p| p.borrow_mut().clear());
                }
                Ok(Reply::Done())
            }
            Command::Connect {
                address,
                profile,
                enroll,
            } => {
                let peer = PEERS.lock(|p| {
                    p.borrow()
                        .iter()
                        .find(|p| host_address(p.address.addr) == address)
                        .copied()
                });
                let Some(peer) = peer else {
                    complete(request.id, Err(Error::UnknownPeer), generation).await;
                    continue;
                };
                if peer.profile != profile {
                    complete(request.id, Err(Error::InvalidProfile), generation).await;
                    continue;
                }
                if settings.get_bond(peer.address.addr).await.is_some() {
                    complete(request.id, Err(Error::InvalidProfile), generation).await;
                    continue;
                }
                // The host can leave while this waits for the settings, which are locked during
                // a flash write. `usb_lost` couldn't stop this session, which has no slot yet.
                if usb::generation() != generation {
                    continue;
                }
                let slot = SESSIONS.lock(|s| {
                    let mut s = s.borrow_mut();
                    let i = reserve(&mut s, address, profile)?;
                    STOP[i].reset();
                    COMMANDS[i].clear();
                    Ok(i)
                });
                match slot {
                    Ok(slot) => {
                        match accessory_session(
                            stack,
                            settings,
                            slot,
                            peer,
                            enroll,
                            request.id,
                            generation,
                            queued.received,
                        ) {
                            Ok(token) => {
                                spawner.spawn(token);
                                continue;
                            }
                            Err(_) => {
                                SESSIONS.lock(|s| s.borrow_mut()[slot] = None);
                                Err(Error::Busy)
                            }
                        }
                    }
                    Err(error) => Err(error),
                }
            }
            Command::Disconnect { address } => {
                let result = SESSIONS.lock(|s| {
                    let mut s = s.borrow_mut();
                    let (i, state) = s
                        .iter_mut()
                        .enumerate()
                        .find_map(|(i, s)| {
                            s.as_mut().filter(|s| s.address == address).map(|s| (i, s))
                        })
                        .ok_or(Error::NotConnected)?;
                    if state.disconnect.is_some() {
                        return Err(Error::Busy);
                    }
                    state.disconnect = Some((request.id, generation));
                    STOP[i].signal(());
                    Ok(())
                });
                match result {
                    Ok(()) => continue,
                    Err(e) => Err(e),
                }
            }
            Command::MarkerDemand { address, .. } | Command::MarkerMode { address, .. } => {
                match queue_marker_command(
                    address,
                    Queued {
                        request: MarkerCommand::Control(request),
                        received: queued.received,
                        generation,
                    },
                ) {
                    Ok(()) => continue,
                    Err(error) => Err(error),
                }
            }
        };
        complete(request.id, result, generation).await;
    }
}

async fn secure_marker(
    conn: &Connection<'static, crate::Pool>,
    settings: &crate::storage::Settings,
    peer: Peer,
    enroll: bool,
    slot: usize,
    token: u64,
) -> Result<(), Error> {
    let known = settings
        .get_accessory_bond(peer.address.addr.into_inner())
        .await
        .filter(|b| b.is_bonded && b.security_level > 0);
    let timeout = Duration::from_secs(15);
    if let Some(bond) = marker_link::secure(conn, enroll, known.as_ref(), timeout).await? {
        crate::storage::persist_accessory_bond(bond, slot, token)
            .await
            .map_err(|_| Error::BondStorage)?;
    }
    Ok(())
}

/// Finds the marker board's OTA characteristic. `Ok(None)` means the board predates radio OTA.
async fn find_ota_characteristic(
    client: &GattClient<'_, crate::Controller, crate::Pool, 4>,
    service: &ServiceHandle,
) -> Result<Option<Characteristic<u8>>, Error> {
    match client
        .characteristic_by_uuid(
            service,
            &Uuid::from(u128::from_be_bytes(marker_control::OTA_UUID)),
        )
        .await
    {
        Ok(characteristic) => Ok(Some(characteristic)),
        Err(BleHostError::BleHost(trouble_host::Error::NotFound)) => Ok(None),
        Err(_) => Err(Error::Gatt),
    }
}

#[embassy_executor::task(pool_size = ACCESSORY_CAPACITY)]
async fn accessory_session(
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
    settings: &'static crate::storage::Settings,
    slot: usize,
    peer: Peer,
    enroll: bool,
    connect_id: u32,
    generation: u32,
    received: Instant,
) {
    let conn = RefCell::new(None::<Connection<'static, crate::Pool>>);
    let connected = Cell::new(false);
    let pending = Cell::new(None::<Pending>);
    // Looked up on the first OTA command. `Some(None)`: the board has no OTA characteristic.
    let mut ota_characteristic: Option<Option<Characteristic<u8>>> = None;
    let run = async {
        let mut central = stack.central();
        let config = ConnectConfig {
            connect_params: RequestedConnParams {
                min_connection_interval: Duration::from_micros(ACCESSORY_INTERVAL),
                max_connection_interval: Duration::from_micros(ACCESSORY_INTERVAL),
                ..Default::default()
            },
            scan_config: ScanConfig {
                filter_accept_list: &[peer.address],
                ..Default::default()
            },
        };
        let turn = super::central::RADIO.turn(true).await;
        let connection = with_timeout(Duration::from_secs(10), central.connect(&config))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Disconnected)?;
        drop(turn);
        let mut guard = conn.borrow_mut();
        let connection = guard.insert(connection);
        if peer.profile == Profile::MarkerControlBoard {
            secure_marker(
                connection,
                settings,
                peer,
                enroll,
                slot,
                (u64::from(generation) << 32) | u64::from(connect_id),
            )
            .await?;
        } else {
            connection
                .set_bondable(false)
                .map_err(|_| Error::Security)?;
        }
        let client = with_timeout(
            Duration::from_secs(5),
            GattClient::<_, _, 4>::new(stack, connection),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Gatt)?;
        let mut marker_update_only = false;
        let mut ota_frame = marker_control::MAX_OTA_WRITE as u16;
        let mut marker_version = odyssey_protocol::FirmwareVersion::Unknown;
        let operations = async {
            let setup = async {
                let services = client
                    .services_by_uuid(&Uuid::from(u128::from_be_bytes(
                        peer.profile.service_uuid(),
                    )))
                    .await
                    .map_err(|_| Error::Gatt)?;
                let service = services.first().ok_or(Error::InvalidProfile)?;
                let characteristic: Characteristic<u8> = client
                    .characteristic_by_uuid(
                        service,
                        &Uuid::from(u128::from_be_bytes(peer.profile.characteristic_uuid())),
                    )
                    .await
                    .map_err(|_| Error::Gatt)?;
                Ok::<_, Error>((service.clone(), characteristic))
            };
            let (service, characteristic) = with_timeout(Duration::from_secs(5), setup)
                .await
                .map_err(|_| Error::Timeout)??;
            let mut listener = if peer.profile == Profile::MarkerControlBoard {
                marker_link::Negotiated {
                    update_only: marker_update_only,
                    ota_frame,
                    firmware_version: marker_version,
                } = with_timeout(
                    Duration::from_secs(5),
                    marker_link::negotiate(&client, &service),
                )
                .await
                .map_err(|_| Error::Timeout)??;
                if !marker_update_only {
                    with_timeout(
                        Duration::from_secs(5),
                        client.write_characteristic(&characteristic, &[0]),
                    )
                    .await
                    .map_err(|_| Error::Timeout)?
                    .map_err(|_| Error::Security)?;
                }
                None
            } else {
                Some(
                    with_timeout(
                        Duration::from_secs(5),
                        client.subscribe(&characteristic, false),
                    )
                    .await
                    .map_err(|_| Error::Timeout)?
                    .map_err(|_| Error::Gatt)?,
                )
            };
            SESSIONS.lock(|s| {
                if let Some(s) = &mut s.borrow_mut()[slot] {
                    s.connected = true;
                }
            });
            complete(connect_id, Ok(Reply::Done()), generation).await;
            connected.set(true);
            send(
                DongleToHost::AccessoryEvent(Event::Connected {
                    address: host_address(peer.address.addr),
                    profile: peer.profile,
                }),
                generation,
            )
            .await;
            if let Some(listener) = listener.as_mut() {
                loop {
                    let notification = listener.next().await;
                    let mut data = heapless::Vec::new();
                    if data.extend_from_slice(notification.as_ref()).is_err() {
                        return Err(Error::NotificationTooLarge);
                    }
                    // Backpressure must not silently turn shot loss into a healthy session.
                    if crate::HOST_RESPONSES
                        .try_send(DongleToHost::AccessoryEvent(Event::Notification {
                            address: host_address(peer.address.addr),
                            profile: peer.profile,
                            data: data.into(),
                        }))
                        .is_err()
                    {
                        return Err(Error::Busy);
                    }
                }
            }
            let mut receipts = None;
            let mut outstanding = 0;
            loop {
                let queued = COMMANDS[slot].receive().await;
                if queued.generation != generation {
                    continue;
                }
                pending.set(Some(queued.request.pending()));
                let request = match queued.request {
                    MarkerCommand::Control(request) => request,
                    MarkerCommand::Ota(reply, request) => {
                        if ota_characteristic.is_none() {
                            ota_characteristic =
                                Some(find_ota_characteristic(&client, &service).await?);
                        }
                        let Some(characteristic) =
                            ota_characteristic.as_ref().and_then(Option::as_ref)
                        else {
                            reply.send(Err(WireError::Unsupported), generation).await;
                            pending.set(None);
                            continue;
                        };
                        if request.frame.len() > usize::from(ota_frame) {
                            reply
                                .send(Err(WireError::InvalidArgument), generation)
                                .await;
                            pending.set(None);
                            continue;
                        }
                        let data = matches!(
                            odyssey_protocol::ota::Request::decode(&request.frame),
                            Ok(odyssey_protocol::ota::Request::Data { .. })
                        );
                        if request.frame.is_empty() || data {
                            if (data && outstanding == marker_control::OTA_WINDOW)
                                || (!data && outstanding == 0)
                            {
                                reply
                                    .send(Err(WireError::InvalidArgument), generation)
                                    .await;
                                pending.set(None);
                                continue;
                            }
                            let operation = async {
                                if receipts.is_none() {
                                    receipts = Some(
                                        client
                                            .subscribe(characteristic, false)
                                            .await
                                            .map_err(|_| Error::Gatt)?,
                                    );
                                }
                                if data {
                                    client
                                        .write_characteristic_without_response(
                                            characteristic,
                                            &request.frame,
                                        )
                                        .await
                                        .map_err(|_| Error::Gatt)?;
                                    outstanding += 1;
                                    Ok::<_, Error>(None)
                                } else {
                                    let receipt =
                                        receipts.as_mut().ok_or(Error::Gatt)?.next().await;
                                    outstanding -= 1;
                                    Ok(Some(receipt.as_ref().try_into().map_err(|_| Error::Gatt)?))
                                }
                            };
                            let status = with_timeout(Duration::from_secs(5), operation)
                                .await
                                .map_err(|_| Error::Timeout)??;
                            reply
                                .send(
                                    Ok(MarkerOtaReply {
                                        status,
                                        max_frame: ota_frame,
                                        firmware_version: marker_version.clone(),
                                    }),
                                    generation,
                                )
                                .await;
                            pending.set(None);
                            continue;
                        }
                        if outstanding != 0 {
                            // Disconnect rather than carry stale notifications into another upload.
                            return Err(Error::Gatt);
                        }
                        let write = with_timeout(
                            Duration::from_secs(5),
                            client.write_characteristic(characteristic, &request.frame),
                        )
                        .await;
                        let result = match write {
                            Err(_) => Err(Error::Timeout),
                            // An ATT refusal rejects the frame, not the link.
                            Ok(Err(BleHostError::BleHost(trouble_host::Error::Att(_)))) => {
                                reply.send(Err(WireError::Failed), generation).await;
                                pending.set(None);
                                continue;
                            }
                            Ok(Err(_)) => Err(Error::Gatt),
                            Ok(Ok(())) => {
                                let mut status = [0; odyssey_protocol::ota::STATUS_LEN];
                                match with_timeout(
                                    Duration::from_secs(5),
                                    client.read_characteristic(characteristic, &mut status),
                                )
                                .await
                                {
                                    Ok(Ok(len)) if len == status.len() => Ok(Some(status)),
                                    Ok(_) => Err(Error::Gatt),
                                    Err(_) => Err(Error::Timeout),
                                }
                            }
                        };
                        let answer = result.map(|status| MarkerOtaReply {
                            status,
                            max_frame: ota_frame,
                            firmware_version: marker_version.clone(),
                        });
                        reply
                            .send(answer.map_err(|_| WireError::Failed), generation)
                            .await;
                        pending.set(None);
                        result?;
                        continue;
                    }
                };
                let result = if marker_update_only {
                    Err(Error::Unsupported)
                } else {
                    match request.command {
                        Command::MarkerDemand { active, .. } => {
                            if queued.received.elapsed()
                                > Duration::from_millis(marker_control::RENEW_MILLIS)
                            {
                                Err(Error::Timeout)
                            } else {
                                with_timeout(
                                    Duration::from_secs(3),
                                    client
                                        .write_characteristic(&characteristic, &[u8::from(active)]),
                                )
                                .await
                                .map_err(|_| Error::Timeout)
                                .and_then(|result| {
                                    result.map(|()| Reply::Done()).map_err(|_| Error::Gatt)
                                })
                            }
                        }
                        Command::MarkerMode { mode, .. } => {
                            let write = async {
                                let mode_characteristic: Characteristic<u8> = client
                                    .characteristic_by_uuid(
                                        &service,
                                        &Uuid::from(u128::from_be_bytes(marker_control::MODE_UUID)),
                                    )
                                    .await
                                    .map_err(|_| Error::Gatt)?;
                                client
                                    .write_characteristic(&mode_characteristic, &[mode as u8])
                                    .await
                                    .map(|()| Reply::Done())
                                    .map_err(|_| Error::Gatt)
                            };
                            with_timeout(Duration::from_secs(5), write)
                                .await
                                .map_err(|_| Error::Timeout)
                                .and_then(|result| result)
                        }
                        _ => Err(Error::Unsupported),
                    }
                };
                if matches!(result, Err(Error::Unsupported)) {
                    complete(request.id, result, generation).await;
                    pending.set(None);
                    continue;
                }
                complete(request.id, result, generation).await;
                pending.set(None);
                if let Err(e) = result {
                    return Err(e);
                }
            }
        };
        let connection_events = async {
            loop {
                match connection.next().await {
                    ConnectionEvent::Disconnected { .. } => return Error::Disconnected,
                    ConnectionEvent::PairingFailed(_) => return Error::Security,
                    _ => {}
                }
            }
        };
        match select(connection_events, select(client.task(), operations)).await {
            Either::First(error) => Err(error),
            Either::Second(Either::First(_)) => Err(Error::Gatt),
            Either::Second(Either::Second(result)) => result,
        }
    };
    let setup_deadline = async {
        embassy_time::Timer::at(
            received + Duration::from_millis(wire::REQUEST_TIMEOUT_MILLIS - 3_000),
        )
        .await;
        if connected.get() {
            core::future::pending::<()>().await;
        }
    };
    let result = match select(STOP[slot].wait(), select(setup_deadline, run)).await {
        Either::First(()) => Err(Error::Disconnected),
        Either::Second(Either::First(())) => Err(Error::Timeout),
        Either::Second(Either::Second(result)) => result,
    };
    SESSIONS.lock(|s| {
        if let Some(s) = &mut s.borrow_mut()[slot] {
            s.closing = true;
        }
    });
    let disconnect_result = if let Some(connection) = conn.borrow_mut().take() {
        with_timeout(Duration::from_secs(3), marker_link::close(&connection))
            .await
            .map(|()| Reply::Done())
            .map_err(|_| Error::Timeout)
    } else {
        Ok(Reply::Done())
    };
    if peer.profile == Profile::MarkerControlBoard {
        let saved = settings
            .get_accessory_bond(peer.address.addr.into_inner())
            .await;
        super::security::forget(stack, peer.address.addr);
        if let Some(bond) = saved {
            let _ = stack.add_bond_information(marker_link::bond_information(&bond));
        }
    }
    SESSIONS.lock(|s| {
        if let Some(s) = &mut s.borrow_mut()[slot] {
            s.connected = false;
        }
    });
    if !connected.get() {
        complete(connect_id, result, generation).await;
    }
    if let Some(request) = pending.get() {
        request.disconnected(generation).await;
    }
    while let Ok(queued) = COMMANDS[slot].try_receive() {
        queued
            .request
            .pending()
            .disconnected(queued.generation)
            .await;
    }
    if usb::generation() == generation {
        if let Err(error) = result {
            send(
                DongleToHost::AccessoryEvent(Event::Error {
                    address: host_address(peer.address.addr),
                    error,
                }),
                generation,
            )
            .await;
        }
        send(
            DongleToHost::AccessoryEvent(Event::Disconnected {
                address: host_address(peer.address.addr),
            }),
            generation,
        )
        .await;
    }
    let disconnect_id = SESSIONS.lock(|s| s.borrow()[slot].and_then(|s| s.disconnect));
    if let Some((id, request_epoch)) = disconnect_id {
        complete(id, disconnect_result, request_epoch).await;
    }
    SESSIONS.lock(|s| s.borrow_mut()[slot] = None);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accessory_budget_never_takes_tracker_slots() {
        let mut sessions = [None; ACCESSORY_CAPACITY];
        for i in 0..ACCESSORY_CAPACITY {
            assert_eq!(
                reserve(&mut sessions, [i as u8; 6], Profile::DryFireMag),
                Ok(i)
            );
        }
        assert_eq!(
            reserve(&mut sessions, [0; 6], Profile::DryFireMag),
            Err(Error::Busy)
        );
        assert_eq!(
            reserve(&mut sessions, [99; 6], Profile::DryFireMag),
            Err(Error::Capacity)
        );
        sessions[1] = None;
        assert_eq!(reserve(&mut sessions, [99; 6], Profile::MantisX), Ok(1));
        assert_eq!(
            wire::TOTAL_CAPACITY - sessions.iter().flatten().count(),
            odyssey_protocol::v1::MAX_DEVICES
        );
    }

    #[test]
    fn name_only_discovery_and_host_address_order() {
        assert_eq!(
            advertised_profile(b"\x08\x09mAnTiSx"),
            Some(Profile::MantisX)
        );
        assert_eq!(
            advertised_profile(b"\x0b\x09DryFireMag"),
            Some(Profile::DryFireMag)
        );
        assert_eq!(advertised_profile(b"\x08\x09not-a-peer"), None);
        assert_eq!(
            host_address(BdAddr::new([1, 2, 3, 4, 5, 6])),
            [6, 5, 4, 3, 2, 1]
        );
    }

    #[test]
    fn advertisements_require_whole_matching_uuid() {
        for profile in [
            Profile::MarkerControlBoard,
            Profile::DryFireMag,
            Profile::MantisX,
        ] {
            let mut data = [0; 18];
            data[0] = 17;
            data[1] = 7;
            let mut uuid = profile.service_uuid();
            uuid.reverse();
            data[2..].copy_from_slice(&uuid);
            assert_eq!(advertised_profile(&data), Some(profile));
            assert_eq!(advertised_profile(&data[..17]), None);
            data[0] = 255;
            assert_eq!(advertised_profile(&data), None);
        }
    }

    #[test]
    fn pairing_window_requires_marker_service_data_and_valid_payload() {
        let mut data = [0; 21];
        data[0] = 19;
        data[1] = 0x21;
        let mut uuid = marker_control::SERVICE_UUID;
        uuid.reverse();
        data[2..18].copy_from_slice(&uuid);
        data[18] = odyssey_protocol::MARKER_PAIRING_STATE_REVISION;
        data[19] = marker_control::ENROLLMENT_SECONDS;
        assert_eq!(advertised_pairing_window(&data), Some(180));
        assert_eq!(advertised_profile(&data), Some(Profile::MarkerControlBoard));
        data[19] = 0;
        assert_eq!(advertised_pairing_window(&data), Some(0));
        data[19] = 181;
        assert_eq!(advertised_pairing_window(&data), None);
        data[19] = 1;
        data[18] += 1;
        assert_eq!(advertised_pairing_window(&data), None);
        data[18] = odyssey_protocol::MARKER_PAIRING_STATE_REVISION;
        for end in 0..20 {
            assert_eq!(advertised_pairing_window(&data[..end]), None);
        }
        data[0] = 20;
        assert_eq!(advertised_pairing_window(&data), None);
        data[0] = 19;
        data[2] ^= 1;
        assert_eq!(advertised_pairing_window(&data), None);
        data[2] ^= 1;
        data[1] = 7;
        assert_eq!(advertised_pairing_window(&data), None);
        assert_eq!(advertised_pairing_window(b"\x0f\x09Odyssey Marker"), None);
    }
}
