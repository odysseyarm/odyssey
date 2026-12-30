//! BLE peripheral: advertising, bonding and pairing, and the control and data L2CAP channels
//! that carry `v1` messages.
//!
//! [`run`] serves one connection at a time and moves messages between L2CAP and the
//! `l2cap_bridge` queues. The [`Board`] stores the bonds. Device control drives pairing mode and
//! bond reloads through the functions at the end of this module.

use backon::{ConstantBuilder, EmbassySleeper, Retryable};
use bt_hci::cmd;
use bt_hci::cmd::le::{LeReadLocalSupportedFeatures, LeSetDataLength};
use bt_hci::controller::ControllerCmdSync;
use embassy_futures::join::join3;
use embassy_futures::select::{Either3, select, select3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use odyssey_protocol::link::{PSM_CONTROL, PSM_DATA};
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::rpc::tracker_requests;
use odyssey_protocol::v1::{BLE_SDU, BondSlot, BondedDevice, PairingResult};
use trouble_host::prelude::*;

use crate::packing::PACKING_TARGET;
use crate::pairing::{End, Opened, Pairing, Requester};

const CONNECTIONS_MAX: usize = 1;

/// One L2CAP channel for control packets, one for streaming data.
const L2CAP_CHANNELS_MAX: usize = 2;

type Pool = DefaultPacketPool;
const HOST_BONDS_MAX: usize = 2 * odyssey_protocol::control::MAX_BONDS;

/// The stored bonds as the Bluetooth host needs them. A bond whose address kind is not known yet is
/// in it once for each kind.
pub type HostBonds = heapless::Vec<BondInformation, HOST_BONDS_MAX>;

/// Every slot for a bond is in use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BondsFull;

/// What the peripheral needs from the board.
pub trait Board {
    /// Returns the stored bonds.
    fn bonds(&self) -> HostBonds;

    /// Stores the bond that a pairing made, in place of an older one with the same host.
    ///
    /// # Errors
    ///
    /// Returns [`BondsFull`] when the host is new and there is no room for it.
    fn store_bond(&self, bond: &BondInformation) -> Result<(), BondsFull>;

    /// Notes which address the host of a stored bond uses, now that its key was right.
    fn learn_bond_address(&self, bond: &BondInformation);

    /// Called when the Bluetooth host is set up.
    fn started(&self);

    /// Called with the version that the net core reports.
    fn netcore_answered(&self, version: &str);

    /// Called after [`is_connected`] changed.
    fn connection_changed(&self);
}

fn is_bonded(board: &impl Board, identity: &Identity) -> bool {
    board
        .bonds()
        .iter()
        .any(|bond| bond.identity.match_identity(identity))
}

/// The longest link-layer payload, and the time that a packet with it takes on the 2M PHY. The
/// dongle asks for the same. `dongle-link`'s `airtime` says why it is not more.
const LINK_PAYLOAD: u16 = 251;
const LINK_PAYLOAD_MICROS: u16 = 1_064;

/// The time that the controller sets aside for each turn of the link, in microseconds. The dongle
/// can ask for a turn every 2.5 ms, and the controller's own 7.5 ms would run into the next ones.
/// A turn still goes on for longer if there is more to send and the next one is not due.
const TURN_MICROS: u32 = 2_500;

cmd! {
    /// Nordic's vendor command that sets the length of a turn on the links that start after it.
    SetTurn(VENDOR_SPECIFIC, 0x105) {
        Params = u32;
        Return = ();
    }
}

/// Largest PDU payload on either channel: a whole link-layer payload less the four-byte L2CAP
/// header.
const L2CAP_MPS: u16 = LINK_PAYLOAD - 4;

#[gatt_server]
struct Server {}

/// Runs the BLE host: loads the stored bonds, advertises, and serves one connection at a time,
/// advertising again whenever the connection ends. Never returns.
///
/// `serial` gives the tracker its address.
pub async fn run<C>(
    controller: C,
    seed: [u8; 32],
    serial: [u8; 6],
    device_name: &'static str,
    prod_prefix: &'static [u8],
    board: &impl Board,
) where
    C: Controller
        + ControllerCmdSync<crate::netcore::ReadNetCoreVersion>
        + ControllerCmdSync<crate::netcore::ReadNetCoreRelease>
        + ControllerCmdSync<SetTurn>
        + ControllerCmdSync<LeSetDataLength>
        + ControllerCmdSync<LeReadLocalSupportedFeatures>,
{
    info!("[adv] advertising task starting");
    // A name set earlier through set_device_name_initial() wins over `device_name`.
    CURRENT_NAME.lock(|n| {
        let mut s = n.borrow_mut();
        if s.is_empty() {
            for c in device_name.chars().take(32) {
                let _ = s.push(c);
            }
        }
    });
    let address = Address::random(odyssey_protocol::control::ble_address(serial));

    let mut resources: HostResources<Pool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX, 1, HOST_BONDS_MAX> =
        HostResources::new();

    ble_crypto::init(seed);
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .register_l2cap_spsm(PSM_CONTROL)
        .register_l2cap_spsm(PSM_DATA)
        .build();
    let mut peripheral = stack.peripheral();
    let runner = stack.runner();
    let server = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: device_name,
        appearance: &appearance::sensor::MOTION_SENSOR,
    }))
    .unwrap();

    board.started();
    let version = crate::netcore::query(&stack, |version| board.netcore_answered(version));
    let _ = join3(ble_task(runner), version, async {
        if let Err(e) = stack.command(SetTurn::new(TURN_MICROS)).await {
            warn!(
                "[ble] setting the turn failed: {:?}",
                crate::fmt::Debug2Format(&e)
            );
        }
        loop {
            // Each cycle rebuilds the bond table and the advertising data from current state, so
            // a request raised before this point is already served.
            DISCONNECT_REQUEST.reset();
            ADVERTISING_STALE.reset();
            let bond_stored = sync_bonds(&stack, &board.bonds());
            info!("[adv] advertising (bond_stored={})", bond_stored);

            let current_name = get_device_name();
            let advertised = select3(
                advertise(current_name.as_str(), prod_prefix, &mut peripheral, &server),
                DISCONNECT_REQUEST.wait(),
                ADVERTISING_STALE.wait(),
            )
            .await;
            let conn = match advertised {
                Either3::First(Ok(conn)) => conn,
                Either3::First(Err(e)) => {
                    warn!("[adv] error (will retry): {:?}", e);
                    Timer::after_millis(250).await;
                    continue;
                }
                Either3::Second(()) | Either3::Third(()) => {
                    info!("[adv] advertising restart requested");
                    Timer::after(ADVERTISING_RESTART_DELAY).await;
                    continue;
                }
            };

            info!(
                "[adv] connection established, pairing_active={}, bond_stored={}",
                is_pairing_active(),
                bond_stored
            );
            // Bonding is allowed in pairing mode, to create a bond, and when a bond
            // is stored, so the link can encrypt with it.
            let bondable = is_pairing_active() || bond_stored;
            info!("[adv] setting bondable={}", bondable);
            if let Err(e) = conn.raw().set_bondable(bondable) {
                warn!("[adv] Failed to configure connection: {:?}", e);
                disconnect_and_wait(&conn).await;
                continue;
            }
            match select3(
                gatt_events_task(&conn, board),
                custom_task(&conn, &stack, board),
                DISCONNECT_REQUEST.wait(),
            )
            .await
            {
                Either3::First(Ok(())) => info!("[adv] central disconnected"),
                Either3::First(Err(e)) => {
                    warn!(
                        "[adv] GATT event handling failed: {:?}, dropping the link",
                        e
                    );
                    disconnect_and_wait(&conn).await;
                }
                Either3::Second(()) => {
                    info!("[adv] L2CAP session ended, dropping the link");
                    disconnect_and_wait(&conn).await;
                }
                Either3::Third(()) => {
                    info!("[adv] disconnect requested");
                    disconnect_and_wait(&conn).await;
                }
            }
            // custom_task may have been cancelled by either of the other futures. Cleanup belongs
            // to this connection owner, not to the tail of a cancellable child future.
            session_ended(board);
        }
    })
    .await;
}

/// Pause before advertising again after a request cut an advertising cycle short.
const ADVERTISING_RESTART_DELAY: Duration = Duration::from_millis(500);

/// How long the controller gets to confirm a local disconnect before advertising resumes.
const DISCONNECT_GRACE: Duration = Duration::from_secs(1);

/// Makes the host's bond table hold exactly the bonds stored in settings, and returns whether
/// there is one. Run before each advertising cycle, so an `AddBond` or `RemoveBond` from
/// device control takes effect on the next connection without a reboot.
fn sync_bonds<C: Controller, P: PacketPool>(
    stack: &Stack<'_, C, P>,
    stored: &[BondInformation],
) -> bool {
    let current: HostBonds = stack.with_bond_information(|bonds| bonds.iter().cloned().collect());
    for bond in current {
        if !stored
            .iter()
            .any(|kept| kept.identity.match_identity(&bond.identity))
        {
            let _ = stack.remove_bond_information(bond.identity);
        }
    }
    let mut loaded = false;
    for bond in stored {
        match stack.add_bond_information(bond.clone()) {
            Ok(()) => loaded = true,
            Err(e) => warn!("[ble] Failed to load bond into host: {:?}", e),
        }
    }
    if !loaded {
        info!("[ble] No bond stored in settings");
    }
    loaded
}

async fn disconnect_and_wait<P: PacketPool>(conn: &GattConnection<'_, '_, P>) {
    conn.raw().disconnect();
    let disconnected = async {
        loop {
            if let GattConnectionEvent::Disconnected { .. } = conn.next().await {
                break;
            }
        }
    };
    if embassy_time::with_timeout(DISCONNECT_GRACE, disconnected)
        .await
        .is_err()
    {
        warn!("[adv] no disconnect event within the grace period, advertising anyway");
    }
}

async fn ble_task<C: Controller, P: PacketPool>(mut runner: Runner<'_, C, P>) {
    loop {
        if let Err(e) = runner.run().await {
            error!("[ble_task] error: {:?}", e);
        }
    }
}

async fn gatt_events_task(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    board: &impl Board,
) -> Result<(), Error> {
    info!("[gatt_events_task] started");
    let reason = loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { reason } => {
                info!("[peripheral] Disconnected: {:?}", reason);
                break reason;
            }
            GattConnectionEvent::Encrypted {
                bond: Some(bond), ..
            } => {
                board.learn_bond_address(&bond);
                // A host that still has its key comes back with it instead of pairing again.
                pairing_done(&bond.identity);
            }
            GattConnectionEvent::PairingComplete {
                security_level: _,
                bond,
            } => {
                info!("[peripheral] Pairing complete!");
                if let Some(bond) = bond {
                    let pairing_active = is_pairing_active();
                    let known = is_bonded(board, &bond.identity);
                    if !pairing_active && !known {
                        // A cancelled/expired pairing must not add a bond later.
                        warn!("[peripheral] Rejecting bond outside the pairing window");
                        request_disconnect();
                        continue;
                    }
                    if board.store_bond(&bond).is_err() {
                        warn!("[peripheral] Rejecting bond: every slot is in use");
                        change_pairing(Pairing::no_room);
                        request_disconnect();
                        continue;
                    }
                    info!("[peripheral] Bond queued for flash");

                    pairing_done(&bond.identity);
                }
            }
            GattConnectionEvent::DataLengthUpdated {
                max_tx_octets,
                max_rx_octets,
                ..
            } => {
                info!(
                    "[peripheral] packets of tx={} rx={} bytes",
                    max_tx_octets, max_rx_octets
                );
            }
            GattConnectionEvent::ConnectionRateChanged { conn_interval, .. } => {
                info!("[peripheral] interval of {} us", conn_interval.as_micros());
            }
            GattConnectionEvent::PairingFailed(err) => {
                warn!("[peripheral] Pairing failed: {:?}", err);
            }
            GattConnectionEvent::Gatt { event } => {
                trace!("[peripheral] GATT event");
                let result = if conn.raw().security_level()?.encrypted() {
                    None
                } else {
                    Some(AttErrorCode::INSUFFICIENT_ENCRYPTION)
                };
                let reply_result = if let Some(code) = result {
                    event.reject(code)
                } else {
                    event.accept()
                };
                match reply_result {
                    Ok(reply) => reply.send().await,
                    Err(_) => {}
                }
            }
            _ => {}
        }
    };
    info!("[gatt_events_task] completed with reason: {:?}", reason);

    if let Err(err) = reason.to_result() {
        warn!(
            "[gatt_events_task] Disconnect reason {:?}, keeping bond",
            err
        );
    }

    Ok(())
}

async fn advertise<'values, 'server, C: Controller>(
    device_name: &str,
    prod_prefix: &[u8],
    peripheral: &mut Peripheral<'values, C, DefaultPacketPool>,
    server: &'server Server<'values>,
) -> Result<GattConnection<'values, 'server, DefaultPacketPool>, BleHostError<C::Error>> {
    info!("[advertise] Starting to advertise");
    let mut advertiser_data = [0; 31];
    let mut scan_rsp_data = [0; 31];

    const COMPANY_ID: u16 = 0x068A; // Raytac

    let pairing_on = is_pairing_active();
    let mut service = [0; 17];
    service[..16].copy_from_slice(&odyssey_protocol::control::TRACKER_SERVICE_UUID.to_le_bytes());
    service[16] = u8::from(pairing_on);
    let fields = [
        AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
        AdStructure::Unknown {
            ty: 0x21,
            data: &service,
        },
        AdStructure::ManufacturerSpecificData {
            company_identifier: COMPANY_ID,
            payload: prod_prefix,
        },
    ];
    let adv_len = AdStructure::encode_slice(
        if pairing_on { &fields } else { &fields[..2] },
        &mut advertiser_data,
    )?;
    let scan_name = shortened_name(device_name, 29);
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::ShortenedLocalName(scan_name.as_bytes())],
        &mut scan_rsp_data[..],
    )?;
    let advertiser = peripheral
        .advertise(
            &Default::default(),
            Advertisement::ConnectableScannableUndirected {
                adv_data: &advertiser_data[..adv_len],
                scan_data: &scan_rsp_data[..scan_len],
            },
        )
        .await?;
    info!("[advertise] Now advertising, waiting for connection...");
    if pairing_on {
        change_pairing(Pairing::advertised);
    }
    let conn = advertiser.accept().await?.with_attribute_server(server)?;
    info!("[advertise] Connection accepted!");
    Ok(conn)
}

fn shortened_name(name: &str, max_bytes: usize) -> &str {
    let mut end = name.len().min(max_bytes);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// How long one L2CAP accept waits for the central to open the channel.
const L2CAP_ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);

/// Attempts to accept one L2CAP channel. Only timeouts are retried.
const MAX_L2CAP_ACCEPT_ATTEMPTS: usize = 5;

enum AcceptError<E> {
    TimedOut,
    Failed(E),
}

/// Accepts L2CAP channel number `which` (for logging), retrying on timeout with no delay. Logs and
/// returns `None` when the accept fails or every attempt times out.
async fn accept_l2cap<'a, C: Controller, P: PacketPool>(
    stack: &'a Stack<'_, C, P>,
    listener: &L2capChannelListener<'a, C, P>,
    configs: &[(u16, &L2capChannelConfig)],
    which: u8,
) -> Option<(u16, L2capChannel<'a, P>)> {
    let mut attempts = 0usize;
    let accepted = (|| {
        attempts += 1;
        let attempt = attempts;
        async move {
            match embassy_time::with_timeout(L2CAP_ACCEPT_TIMEOUT, async {
                let pending = listener.next().await?;
                let psm = pending.spsm();
                let config = configs
                    .iter()
                    .find(|(candidate, _)| *candidate == psm)
                    .map(|(_, config)| *config)
                    .ok_or(Error::InvalidValue)?;
                let channel = pending.accept(stack, config).await?;
                Ok::<_, BleHostError<C::Error>>((psm, channel))
            })
            .await
            {
                Ok(Ok(ch)) => Ok(ch),
                Ok(Err(e)) => Err(AcceptError::Failed(e)),
                Err(_) => {
                    warn!(
                        "[custom_task] L2CAP channel {} accept timeout (attempt {}/{})",
                        which, attempt, MAX_L2CAP_ACCEPT_ATTEMPTS
                    );
                    Err(AcceptError::TimedOut)
                }
            }
        }
    })
    .retry(
        ConstantBuilder::default()
            .with_delay(core::time::Duration::ZERO)
            .with_max_times(MAX_L2CAP_ACCEPT_ATTEMPTS - 1),
    )
    .sleep(EmbassySleeper)
    .when(|e| matches!(e, AcceptError::TimedOut))
    .await;
    match accepted {
        Ok(ch) => Some(ch),
        Err(AcceptError::Failed(e)) => {
            error!(
                "[custom_task] Failed to accept L2CAP channel {}: {:?}",
                which, e
            );
            None
        }
        Err(AcceptError::TimedOut) => {
            error!(
                "[custom_task] Failed to accept L2CAP channel {} after {} attempts, giving up",
                which, MAX_L2CAP_ACCEPT_ATTEMPTS
            );
            None
        }
    }
}

async fn custom_task<'a, C, P: PacketPool>(
    conn: &GattConnection<'_, '_, P>,
    stack: &'a Stack<'_, C, P>,
    board: &impl Board,
) where
    C: Controller
        + ControllerCmdSync<LeSetDataLength>
        + ControllerCmdSync<LeReadLocalSupportedFeatures>,
{
    info!("[custom_task] started");

    // The central sizes its SDUs to this MTU, so it never sends a transfer the unit would
    // close the link over.
    let l2cap_control_config = L2capChannelConfig {
        mtu: Some(BLE_SDU as u16),
        mps: Some(L2CAP_MPS),
        flow_policy: CreditFlowPolicy::Every(4),
        initial_credits: Some(16),
    };

    let l2cap_data_config = L2capChannelConfig {
        mtu: Some(BLE_SDU as u16),
        mps: Some(L2CAP_MPS),
        flow_policy: CreditFlowPolicy::Every(4),
        initial_credits: Some(16),
    };

    info!(
        "[custom_task] Accepting L2CAP channels on PSM {:04x} (control) and {:04x} (data)",
        PSM_CONTROL, PSM_DATA
    );

    let listener = L2capChannel::listen(stack, conn.raw());
    let configs = [
        (PSM_CONTROL, &l2cap_control_config),
        (PSM_DATA, &l2cap_data_config),
    ];
    let (mut control, mut data) = (None, None);
    for which in 1..=2 {
        let Some((psm, channel)) = accept_l2cap(stack, &listener, &configs, which).await else {
            return;
        };
        let slot = if psm == PSM_CONTROL {
            &mut control
        } else {
            &mut data
        };
        if slot.replace(channel).is_some() {
            warn!("[custom_task] Duplicate L2CAP PSM");
            return;
        }
    }
    let (Some(l2cap_control_channel), Some(l2cap_data_channel)) = (control, data) else {
        return;
    };

    // L2CAP is independent of GATT: its accept path does not enforce GATT's encryption check.
    // Only a stored peer may issue commands or receive reports, including after pairing.
    let encrypted = conn
        .raw()
        .security_level()
        .is_ok_and(|level| level.encrypted());
    let peer = conn.raw().peer_identity();
    let known_peer = is_bonded(board, &peer);
    if !encrypted || !known_peer {
        warn!("[custom_task] Rejecting unencrypted or unknown L2CAP peer");
        return;
    }
    session_started(board, peer);

    // Each side asks for its own direction. Without it, a link carries 27 bytes a packet.
    if let Err(e) = conn
        .raw()
        .update_data_length(stack, LINK_PAYLOAD, LINK_PAYLOAD_MICROS)
        .await
    {
        warn!(
            "[custom_task] long packets refused: {:?}",
            crate::fmt::Debug2Format(&e)
        );
    }

    // The pumps run whatever transport carries reports. While USB does, object mode queues only
    // replies to requests that came over BLE, and the link otherwise idles until USB goes away.
    let l2cap_channels = crate::l2cap_bridge::channels();

    info!("[custom_task] L2CAP bridge ready, splitting channels");

    let (control_writer, control_reader) = l2cap_control_channel.split();
    let (data_writer, data_reader) = l2cap_data_channel.split();

    info!("[custom_task] Spawning 4 independent tasks: control_tx, control_rx, data_tx, data_rx");

    use embassy_futures::select::{Either4, select4};
    match select4(
        control_tx_task(stack, control_writer, l2cap_channels.control_tx),
        control_rx_task(stack, control_reader, l2cap_channels.control_rx),
        data_tx_task(stack, data_writer, l2cap_channels.data_tx),
        data_rx_task(stack, data_reader, l2cap_channels.data_rx),
    )
    .await
    {
        Either4::First(_) => info!("[custom_task] control_tx_task exited"),
        Either4::Second(_) => info!("[custom_task] control_rx_task exited"),
        Either4::Third(_) => info!("[custom_task] data_tx_task exited"),
        Either4::Fourth(_) => info!("[custom_task] data_rx_task exited"),
    }

    info!("[custom_task] exiting - L2CAP channels closed, BLE disconnected");
}

async fn control_tx_task<'a, C: Controller, P: PacketPool>(
    stack: &'a Stack<'_, C, P>,
    mut channel: L2capChannelWriter<'a, P>,
    tx_queue: &'static crate::l2cap_bridge::L2capControlTxChannel,
) {
    info!("[control_tx_task] started");
    let mut tx_buf = [0u8; PACKING_TARGET];

    loop {
        let msg = tx_queue.receive().await;
        let mut writer = Writer::new(&mut tx_buf, PACKING_TARGET);
        if let Err(e) = writer.push(&msg) {
            error!(
                "[control_tx_task] Failed to serialize control message: {}",
                crate::fmt::Debug2Format(&e)
            );
            continue;
        }
        let data = writer.finish();
        let send_start = Instant::now();

        match embassy_time::with_timeout(Duration::from_secs(5), channel.send(stack, data)).await {
            Ok(Ok(())) => {
                crate::l2cap_bridge::control_sent(tx_queue.is_empty());
                info!(
                    "[control_tx_task] TX control: send complete ({} bytes, {}ms)",
                    data.len(),
                    send_start.elapsed().as_millis()
                );
            }
            Ok(Err(e)) => {
                error!("[control_tx_task] L2CAP control send failed: {:?}", e);
                return;
            }
            Err(_) => {
                // send() may already have emitted part of a segmented SDU. Another send
                // on this channel would be interpreted as its continuation, so reconnect.
                error!("[control_tx_task] L2CAP control send timeout, closing link");
                return;
            }
        }
    }
}

async fn data_tx_task<'a, C: Controller, P: PacketPool>(
    stack: &'a Stack<'_, C, P>,
    mut channel: L2capChannelWriter<'a, P>,
    tx_queue: &'static crate::l2cap_bridge::L2capDataTxQueue,
) {
    info!("[data_tx_task] started");
    let mut tx_buf = [0u8; PACKING_TARGET];
    let mut held = None;
    loop {
        let first = match held.take() {
            Some(message) => message,
            None => tx_queue.receive().await,
        };
        let (used, next) =
            match crate::packing::pack_queued(first, || tx_queue.try_receive(), &mut tx_buf) {
                Ok(packed) => packed,
                Err(error) => {
                    error!(
                        "[data_tx_task] Failed to serialize data message: {}",
                        crate::fmt::Debug2Format(&error)
                    );
                    continue;
                }
            };
        held = next;

        match embassy_time::with_timeout(
            Duration::from_secs(5),
            channel.send(stack, &tx_buf[..used]),
        )
        .await
        {
            Ok(Ok(())) => crate::unused::reported(),
            Ok(Err(e)) => {
                warn!(
                    "[data_tx_task] L2CAP data send failed (dropping transfer): {:?}",
                    e
                );
                return;
            }
            Err(_) => {
                // Dropping a timed-out send may leave a partial SDU on the peer.
                warn!("[data_tx_task] L2CAP data send timeout, closing link");
                return;
            }
        }
    }
}

/// Reads SDUs of the control channel and queues their requests. A request the reader cannot
/// decode is refused on the spot.
async fn control_rx_task<'a, C: Controller, P: PacketPool>(
    stack: &'a Stack<'_, C, P>,
    mut channel: L2capChannelReader<'a, P>,
    rx_queue: &'static crate::l2cap_bridge::L2capControlRxChannel,
) {
    info!("[control_rx_task] started");
    // A larger SDU fails the receive, which closes the link.
    let mut rx_buf = [0u8; BLE_SDU];

    loop {
        match channel.receive(stack, &mut rx_buf).await {
            Ok(len) => {
                info!("[control_rx_task] RX control: {} bytes", len);
                for request in tracker_requests(&rx_buf[..len]) {
                    match request {
                        Ok(msg) => {
                            crate::unused::asked(&msg);
                            rx_queue.send(msg).await;
                        }
                        Err(id) => crate::l2cap_bridge::refuse(id),
                    }
                }
            }
            Err(e) => {
                error!("[control_rx_task] L2CAP control receive error: {:?}", e);
                return;
            }
        }
    }
}

async fn data_rx_task<'a, C: Controller, P: PacketPool>(
    stack: &'a Stack<'_, C, P>,
    mut channel: L2capChannelReader<'a, P>,
    rx_queue: &'static crate::l2cap_bridge::L2capDataRxChannel,
) {
    info!("[data_rx_task] started");
    let mut rx_buf = [0u8; BLE_SDU];

    loop {
        match channel.receive(stack, &mut rx_buf).await {
            Ok(len) => {
                for request in tracker_requests(&rx_buf[..len]) {
                    match request {
                        Ok(msg) => {
                            crate::unused::asked(&msg);
                            if rx_queue.try_send(msg).is_err() {
                                warn!("[data_rx_task] data_rx queue full, dropping request");
                            }
                        }
                        Err(id) => crate::l2cap_bridge::refuse(id),
                    }
                }
            }
            Err(e) => {
                error!("[data_rx_task] L2CAP data receive error: {:?}", e);
                return;
            }
        }
    }
}

use core::cell::RefCell;

use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as BmRaw;

/// Request to drop the current connection, or to restart advertising when there is none. `run`
/// reloads the bonds and rebuilds the advertising data before it advertises again.
static DISCONNECT_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Raised when the advertising data no longer matches the pairing state. Only an advertising
/// cycle in progress restarts on it. A connection stays up, and the next cycle builds fresh data
/// anyway.
static ADVERTISING_STALE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The pairing window. Device control opens it and reports its end, and the BLE task tells it what
/// hosts do.
static PAIRING: BlockingMutex<BmRaw, RefCell<Pairing>> =
    BlockingMutex::new(RefCell::new(Pairing::new()));
/// Raised after every change to [`PAIRING`], for device control.
static PAIRING_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

fn change_pairing<T>(change: impl FnOnce(&mut Pairing) -> T) -> T {
    let result = PAIRING.lock(|pairing| change(&mut pairing.borrow_mut()));
    PAIRING_CHANGED.signal(());
    result
}

/// Identity of the bonded host whose L2CAP session is open. Only [`session_started`] and
/// [`session_ended`] change it.
static CONNECTED_PEER: BlockingMutex<BmRaw, core::cell::Cell<Option<Identity>>> =
    BlockingMutex::new(core::cell::Cell::new(None));

/// Opens the L2CAP session of `peer`. From here on the queues belong to it, so they are emptied
/// before it counts as connected and not again until it ends.
fn session_started(board: &impl Board, peer: Identity) {
    crate::l2cap_bridge::channels().drain();
    CONNECTED_PEER.lock(|connected| connected.set(Some(peer)));
    board.connection_changed();
}

/// Undoes [`session_started`]. Also called for a connection that never got a session.
fn session_ended(board: &impl Board) {
    crate::l2cap_bridge::channels().drain();
    CONNECTED_PEER.lock(|connected| connected.set(None));
    board.connection_changed();
}

static CURRENT_NAME: BlockingMutex<BmRaw, RefCell<heapless::String<32>>> =
    BlockingMutex::new(RefCell::new(heapless::String::new()));

/// Sets the advertised name without restarting advertising. Before `run()` this replaces its
/// `device_name`. Afterwards the name takes effect on the next advertising cycle.
pub fn set_device_name_initial(name: &str) {
    CURRENT_NAME.lock(|n| {
        let mut s = n.borrow_mut();
        s.clear();
        for c in name.chars().take(32) {
            let _ = s.push(c);
        }
    });
}

pub fn get_device_name() -> heapless::String<32> {
    CURRENT_NAME.lock(|n| n.borrow().clone())
}

pub fn request_disconnect() {
    DISCONNECT_REQUEST.signal(());
}

/// Opens the pairing window: advertises the pairing data and makes the next connection bondable.
/// Drops the current connection so the host pairs from scratch, unless a window was open already.
/// `full` says that every bond is in use.
pub fn open_pairing(requester: Requester, deadline: Instant, full: bool) -> Opened {
    let opened = change_pairing(|pairing| pairing.open(requester, deadline, full));
    if opened == Opened::New {
        DISCONNECT_REQUEST.signal(());
    }
    opened
}

/// Resolves once a new host can see the tracker, or there is no window to wait for.
pub async fn pairing_visible() {
    while PAIRING.lock(|pairing| pairing.borrow().is_hidden()) {
        PAIRING_CHANGED.wait().await;
    }
}

/// Ends the pairing window because `host` is connected with a stored bond, and keeps its
/// connection.
fn pairing_done(host: &Identity) {
    let mut addr = [0u8; 6];
    addr.copy_from_slice(host.addr.addr.raw());
    if change_pairing(|pairing| pairing.paired(addr)) {
        ADVERTISING_STALE.signal(());
    }
}

/// Closes the pairing window. The caller tells the requester, and then calls [`leave_pairing`].
pub fn cancel_pairing(asker: Requester) -> End {
    change_pairing(|pairing| pairing.cancel(asker))
}

/// Resolves when a host or the deadline ends the pairing window. The caller tells the requester,
/// and then calls [`leave_pairing`].
pub async fn pairing_ended() -> End {
    loop {
        let (end, deadline) = PAIRING.lock(|pairing| {
            let mut pairing = pairing.borrow_mut();
            (pairing.poll_end(Instant::now()), pairing.deadline())
        });
        if let Some(end) = end {
            return end;
        }
        let at_deadline = async {
            match deadline {
                Some(deadline) => Timer::at(deadline).await,
                None => core::future::pending().await,
            }
        };
        select(PAIRING_CHANGED.wait(), at_deadline).await;
    }
}

/// Stops advertising the pairing data, and drops a host that is still pairing.
pub fn leave_pairing(end: &End) {
    if end.drops_link {
        DISCONNECT_REQUEST.signal(());
    }
    ADVERTISING_STALE.signal(());
}

/// What the host learns about the end of the pairing window.
pub fn pairing_result(end: &End) -> PairingResult {
    PairingResult {
        result: end.result.map(|addr| BondedDevice {
            addr,
            name: get_device_name().into(),
        }),
    }
}

/// Reloads stored bonds into the BLE host by restarting an advertising cycle in progress. An
/// open link from another host stays up; the bonds load before the next cycle starts.
pub fn reload_bonds() {
    ADVERTISING_STALE.signal(());
}

pub fn is_pairing_active() -> bool {
    PAIRING.lock(|pairing| pairing.borrow().is_open())
}

/// Lists `bonds` for the host, marking the one whose link is open.
pub fn bond_slots(
    bonds: &[BondInformation],
) -> odyssey_protocol::List<BondSlot, { odyssey_protocol::control::MAX_BONDS }> {
    let connected = CONNECTED_PEER.lock(core::cell::Cell::get);
    let mut slots = odyssey_protocol::List::default();
    for bond in bonds {
        let mut addr = [0u8; 6];
        addr.copy_from_slice(bond.identity.addr.addr.raw());
        if slots.0.iter().any(|slot: &BondSlot| slot.addr == addr) {
            continue;
        }
        let _ = slots.0.push(BondSlot {
            addr,
            connected: connected.is_some_and(|peer| bond.identity.match_identity(&peer)),
        });
    }
    slots
}

/// Whether an encrypted, bonded L2CAP session is up.
pub fn is_connected() -> bool {
    CONNECTED_PEER.lock(|peer| peer.get().is_some())
}

/// Whether the host with identity address `bd_addr` holds the BLE link.
pub fn is_connected_peer(bd_addr: [u8; 6]) -> bool {
    CONNECTED_PEER.lock(|peer| {
        peer.get()
            .is_some_and(|identity| identity.addr.addr.raw() == bd_addr.as_slice())
    })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::{Error, PairingError, UnitMsg};

    use super::*;
    use crate::l2cap_bridge::{CONTROL_TX_DRAINED, channels, session_generation};

    struct NoBonds;

    impl Board for NoBonds {
        fn bonds(&self) -> HostBonds {
            HostBonds::new()
        }

        fn store_bond(&self, _: &BondInformation) -> Result<(), BondsFull> {
            Err(BondsFull)
        }

        fn learn_bond_address(&self, _: &BondInformation) {}
        fn started(&self) {}
        fn netcore_answered(&self, _: &str) {}
        fn connection_changed(&self) {}
    }

    /// Held by each test that opens a pairing window, because a tracker has only one.
    static WINDOW: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Runs `future` on this thread, which only looks at it again when it is woken, as on the
    /// tracker.
    fn run<F: Future>(future: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::sync::Arc::new(Unpark(std::thread::current())).into();
        let mut future = core::pin::pin!(future);
        let give_up = Instant::now() + Duration::from_secs(10);
        loop {
            let mut context = core::task::Context::from_waker(&waker);
            if let core::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
            std::thread::park_timeout(core::time::Duration::from_secs(10));
            assert!(Instant::now() < give_up, "nothing woke it");
        }
    }

    fn open_window(time: Duration) {
        let opened = open_pairing(Requester::Ble, Instant::now() + time, false);
        assert_eq!(opened, Opened::New);
        assert!(DISCONNECT_REQUEST.signaled(), "the host pairs from scratch");
        DISCONNECT_REQUEST.reset();
    }

    #[test]
    fn a_host_with_a_stored_bond_ends_pairing() {
        let _window = WINDOW.lock();
        let host = [1, 2, 3, 4, 5, 6];
        let identity = Address::random(host).into();

        pairing_done(&identity);
        let ended = embassy_futures::poll_once(core::pin::pin!(pairing_ended()));
        assert!(ended.is_pending(), "nobody started pairing");

        open_window(Duration::from_secs(30));
        let end = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(core::time::Duration::from_millis(50));
                change_pairing(Pairing::advertised);
                std::thread::sleep(core::time::Duration::from_millis(50));
                pairing_done(&identity);
            });
            run(pairing_visible());
            assert!(is_pairing_active());
            run(pairing_ended())
        });
        assert_eq!(end.result, Ok(host));
        assert!(!is_pairing_active());
        leave_pairing(&end);
        assert!(!DISCONNECT_REQUEST.signaled(), "the connection has to stay");
    }

    #[test]
    fn a_window_without_a_host_ends_by_itself() {
        let _window = WINDOW.lock();
        open_window(Duration::from_millis(50));
        let end = run(pairing_ended());
        assert_eq!(end.result, Err(PairingError::Timeout));
        assert!(!is_pairing_active());
        leave_pairing(&end);
        assert!(DISCONNECT_REQUEST.signaled(), "a host may still be pairing");
        DISCONNECT_REQUEST.reset();
    }

    #[test]
    fn a_session_keeps_what_is_queued_from_its_start_to_its_end() {
        let answer = |id| UnitMsg::Response {
            id,
            key: odyssey_protocol::v1::rpc::ERROR_KEY,
            result: Err(Error::Busy),
        };
        let queue = channels();
        let before = session_generation();
        assert!(queue.try_send(answer(1)).is_ok());

        session_started(&NoBonds, Address::random([1, 2, 3, 4, 5, 6]).into());
        assert!(is_connected());
        assert_ne!(session_generation(), before);
        assert!(queue.control_tx.is_empty());

        assert!(queue.try_send(answer(2)).is_ok());
        assert!(matches!(
            queue.control_tx.try_receive(),
            Ok(UnitMsg::Response { id: 2, .. })
        ));

        let during = session_generation();
        assert!(queue.try_send(answer(3)).is_ok());
        CONTROL_TX_DRAINED.reset();
        session_ended(&NoBonds);
        assert!(
            CONTROL_TX_DRAINED.signaled(),
            "device control waits for a message that is gone"
        );
        assert!(!is_connected());
        assert_ne!(session_generation(), during);
        assert!(queue.control_tx.is_empty());
    }
}
