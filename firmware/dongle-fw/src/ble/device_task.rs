//! The connection task for one tracker: connect, pair or encrypt, open the control and data
//! L2CAP channels, and relay packets between them and the host queues.

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use backon::{ConstantBuilder, EmbassySleeper, RetryableWithContext};
use defmt::{error, info, warn};
use embassy_futures::select::select;
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use odyssey_protocol::v1::{Channel as UnitChannel, MAX_RELAYED_TRANSFER};
use trouble_host::Stack;
use trouble_host::prelude::{
    AddrKind, Address, BdAddr, Central, ConnectConfig, Connection, CreditFlowPolicy, L2capChannel,
    L2capChannelConfig, PhySet, RequestedConnParams, ScanConfig,
};

use super::central::{
    ActiveConnections, DISCONNECT_COUNT, DROPPED_DATA_TO_HOST, DeviceQueue, DeviceQueues,
    L2CAP_PSM_CONTROL, L2CAP_PSM_DATA,
};
use super::task_slots::{self, TaskSlot};
use super::{DevicePacketChannel, Transfer};

/// Wait between the end of one connection attempt or session and the next
/// connect, whatever ended it. A device that keeps failing pairing or
/// encryption is retried at this pace, never in a tight loop.
const RETRY_BACKOFF: core::time::Duration = core::time::Duration::from_secs(5);

/// Owns one device for its whole lifetime.
///
/// Connects, pairs or encrypts, opens the L2CAP channels, relays packets, and reconnects
/// [`RETRY_BACKOFF`] after any failure or disconnect. Builds its own `Central` from the shared
/// stack.
///
/// Runs until [`task_slots::stop_requested`] fires for `slot`. A stop drops
/// whatever step is in progress, disconnects, removes the device from
/// `active_connections` and `device_queues`, and only then releases `slot`.
#[embassy_executor::task(pool_size = odyssey_protocol::v1::MAX_DEVICES)]
pub async fn device_connection_task(
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
    device_packets: &'static DevicePacketChannel,
    active_connections: &'static ActiveConnections,
    device_queues: &'static DeviceQueues,
    settings: &'static crate::storage::Settings,
    slot: TaskSlot,
    target: BdAddr,
) {
    info!("Device task started for {:02x}", target);

    let central = stack.central();
    let device = Device {
        stack,
        device_packets,
        active_connections,
        device_queues,
        settings,
        target,
    };

    let conn = RefCell::new(None);
    let supervise = async {
        // An attempt always ends in `Err`, so backon waits `RETRY_BACKOFF` and
        // reconnects until the stop signal drops this future.
        let conn = &conn;
        let attempt = |mut central| async move {
            device
                .connect_and_relay(&mut central, &mut *conn.borrow_mut())
                .await;
            device.release(conn).await;
            (central, Err::<(), Reconnect>(Reconnect))
        };
        let _ = attempt
            .retry(
                ConstantBuilder::new()
                    .with_delay(RETRY_BACKOFF)
                    .without_max_times(),
            )
            .sleep(EmbassySleeper)
            .context(central)
            .await;
    };
    select(task_slots::stop_requested(slot), supervise).await;
    device.release(&conn).await;

    info!("Device task for {:02x} stopped", target);
    task_slots::release(slot);
    // The address may have been re-added while this task was stopping, and the
    // manager cannot spawn its replacement until the slot is free.
    crate::ble::central::RESTART_CENTRAL.signal(());
}

/// The retry error of [`device_connection_task`]: every attempt ends and is
/// followed by a reconnect.
struct Reconnect;

#[derive(Clone, Copy)]
struct Device {
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
    device_packets: &'static DevicePacketChannel,
    active_connections: &'static ActiveConnections,
    device_queues: &'static DeviceQueues,
    settings: &'static crate::storage::Settings,
    target: BdAddr,
}

impl Device {
    /// Disconnects the stored connection and removes the device from the
    /// active-connection and device-queue registries. Safe to repeat.
    async fn release(&self, conn: &RefCell<Option<Connection<'static, crate::Pool>>>) {
        if let Some(conn) = conn.borrow_mut().take() {
            conn.disconnect();
        }
        self.active_connections
            .remove(&self.target.into_inner())
            .await;
        self.device_queues
            .unregister(&self.target.into_inner())
            .await;
    }

    /// One connection attempt and, if it gets that far, the session that
    /// follows. Returns on the first failure or when the session ends.
    ///
    /// The connection is stored in `conn` so the caller can disconnect it even
    /// when this future is dropped part way. The caller also undoes the device
    /// queue and active-connection registration.
    async fn connect_and_relay(
        self,
        central: &mut Central<'static, crate::Controller, crate::Pool>,
        conn: &mut Option<Connection<'static, crate::Pool>>,
    ) {
        let Device {
            stack,
            active_connections,
            device_queues,
            settings,
            target,
            ..
        } = self;

        let config = ConnectConfig {
            connect_params: RequestedConnParams {
                min_connection_interval: Duration::from_micros(7500),
                max_connection_interval: Duration::from_micros(7500),
                max_latency: 0,
                min_event_length: Duration::from_micros(0),
                max_event_length: Duration::from_micros(0),
                supervision_timeout: Duration::from_secs(2),
            },
            scan_config: ScanConfig {
                filter_accept_list: &[Address::new(AddrKind::RANDOM, target)],
                phys: PhySet::M1,
                ..Default::default()
            },
        };

        info!("Connecting to {:02x}...", target);
        let connect_lease = crate::ble::central::begin_connect().await;
        let connect_result =
            embassy_time::with_timeout(Duration::from_secs(10), central.connect(&config)).await;
        drop(connect_lease);

        let conn = match connect_result {
            Ok(Ok(new_conn)) => {
                info!("Connected to {:02x}", target);
                conn.insert(new_conn)
            }
            Ok(Err(e)) => {
                error!(
                    "Connection failed for {:02x}: {:?}",
                    target,
                    defmt::Debug2Format(&e)
                );
                return;
            }
            Err(_) => {
                error!("Connect timeout for {:02x}", target);
                return;
            }
        };

        let has_bond = settings.get_bond(target).await.is_some();
        let _ = conn.set_bondable(true);

        if !has_bond {
            info!("No bond found, initiating pairing for {:02x}", target);
            if let Err(e) = conn.request_security() {
                error!("Failed to request security: {:?}", defmt::Debug2Format(&e));
                return;
            }

            let pairing_result = embassy_time::with_timeout(Duration::from_secs(10), async {
                loop {
                    match conn.next().await {
                        trouble_host::prelude::ConnectionEvent::PairingComplete {
                            security_level,
                            bond,
                        } => {
                            info!("Pairing complete: {:?}", security_level);
                            if let Some(bi) = bond {
                                let bd = crate::ble::security::bonddata_from_info(&bi);
                                info!("Storing bond for {:02x}", bd.bd_addr);
                                crate::ble::security::BOND_COMMANDS
                                    .send(crate::ble::security::BondCommand::Store(bd))
                                    .await;
                            }
                            return Ok(());
                        }
                        trouble_host::prelude::ConnectionEvent::PairingFailed(err) => {
                            error!("Pairing failed: {:?}", err);
                            return Err(());
                        }
                        trouble_host::prelude::ConnectionEvent::Disconnected { reason } => {
                            error!("Disconnected during pairing: {:?}", reason);
                            return Err(());
                        }
                        _ => {}
                    }
                }
            })
            .await;

            match pairing_result {
                Ok(Ok(())) => info!("Pairing successful"),
                Ok(Err(())) | Err(_) => {
                    error!("Pairing failed or timed out");
                    return;
                }
            }
        } else {
            info!("Using existing bond for {:02x}", target);
            if let Err(e) = conn.request_security() {
                error!(
                    "Failed to request security for bonded device: {:?}",
                    defmt::Debug2Format(&e)
                );
                return;
            }

            let security_result = embassy_time::with_timeout(Duration::from_secs(10), async {
                loop {
                    match conn.next().await {
                        trouble_host::prelude::ConnectionEvent::PairingComplete {
                            security_level,
                            bond,
                        } => {
                            info!("Encryption established: {:?}", security_level);
                            // A bonded peer may pair again and replace its LTK.
                            // Persist that replacement just like an initial bond.
                            if let Some(bi) = bond {
                                let bd = crate::ble::security::bonddata_from_info(&bi);
                                crate::ble::security::BOND_COMMANDS
                                    .send(crate::ble::security::BondCommand::Store(bd))
                                    .await;
                            }
                            return Ok(());
                        }
                        trouble_host::prelude::ConnectionEvent::PairingFailed(err) => {
                            error!("Encryption failed: {:?}", err);
                            return Err(());
                        }
                        trouble_host::prelude::ConnectionEvent::Disconnected { reason } => {
                            error!("Disconnected during encryption: {:?}", reason);
                            return Err(());
                        }
                        _ => {}
                    }
                }
            })
            .await;

            match security_result {
                Ok(Ok(())) => info!("Encryption successful"),
                Ok(Err(())) | Err(_) => {
                    error!("Encryption failed or timed out");
                    return;
                }
            }
        }

        match conn
            .set_phy(stack, trouble_host::prelude::PhyKind::Le2M)
            .await
        {
            Ok(()) => info!("Requested 2M PHY"),
            Err(e) => match e {
                trouble_host::BleHostError::BleHost(kind) => {
                    error!("2M PHY not supported or change failed: {:?}", kind)
                }
                trouble_host::BleHostError::Controller(_) => {
                    error!("2M PHY change controller error")
                }
            },
        }

        // The largest SDU the relay forwards, so a unit's stack refuses a longer one instead of
        // the dongle dropping it.
        const L2CAP_SDU: u16 = MAX_RELAYED_TRANSFER as u16;
        const L2CAP_MTU: u16 = 251;

        let l2cap_control_config = L2capChannelConfig {
            mtu: Some(L2CAP_SDU),
            mps: Some(L2CAP_MTU - 4),
            flow_policy: CreditFlowPolicy::Every(4),
            initial_credits: Some(16),
        };

        let l2cap_data_config = L2capChannelConfig {
            mtu: Some(L2CAP_SDU),
            mps: Some(L2CAP_MTU - 4),
            flow_policy: CreditFlowPolicy::Every(4),
            initial_credits: Some(16),
        };

        info!(
            "Setting up L2CAP control channel with PSM {:04x}",
            L2CAP_PSM_CONTROL
        );
        let l2cap_control_channel = match embassy_time::with_timeout(
            Duration::from_secs(10),
            L2capChannel::create(stack, conn, L2CAP_PSM_CONTROL, &l2cap_control_config),
        )
        .await
        {
            Ok(Ok(ch)) => ch,
            Ok(Err(e)) => {
                error!(
                    "Failed to create L2CAP control channel: {:?}",
                    defmt::Debug2Format(&e)
                );
                return;
            }
            Err(_) => {
                error!("L2CAP control channel creation timeout");
                return;
            }
        };

        info!(
            "Setting up L2CAP data channel with PSM {:04x}",
            L2CAP_PSM_DATA
        );
        let l2cap_data_channel = match embassy_time::with_timeout(
            Duration::from_secs(10),
            L2capChannel::create(stack, conn, L2CAP_PSM_DATA, &l2cap_data_config),
        )
        .await
        {
            Ok(Ok(ch)) => ch,
            Ok(Err(e)) => {
                error!(
                    "Failed to create L2CAP data channel: {:?}",
                    defmt::Debug2Format(&e)
                );
                return;
            }
            Err(_) => {
                error!("L2CAP data channel creation timeout");
                return;
            }
        };

        let Some(device_queue) = device_queues.register(&target.into_inner()).await else {
            error!("Failed to register device queue for {:02x}", target);
            return;
        };

        if !active_connections.add(&target.into_inner()).await {
            error!("Failed to add device to active connections");
            return;
        }

        info!(
            "Device {:02x} fully connected, starting communication",
            target
        );

        run_connection(
            self,
            conn,
            l2cap_control_channel,
            l2cap_data_channel,
            device_queue,
        )
        .await;

        info!("Device {:02x} disconnected, cleaning up", target);
    }
}

/// Relays packets in both directions until the link drops or either L2CAP
/// channel fails.
async fn run_connection(
    device: Device,
    conn: &Connection<'static, crate::Pool>,
    l2cap_control_channel: L2capChannel<'static, crate::Pool>,
    l2cap_data_channel: L2capChannel<'static, crate::Pool>,
    device_queue: &'static DeviceQueue,
) {
    let Device {
        stack,
        device_packets,
        target,
        ..
    } = device;
    let (mut control_writer, mut control_reader) = l2cap_control_channel.split();
    let (mut data_writer, mut data_reader) = l2cap_data_channel.split();

    let shutdown = Signal::<ThreadModeRawMutex, ()>::new();

    let tx_fut = async {
        loop {
            let transfer = match select(device_queue.receive(), shutdown.wait()).await {
                embassy_futures::select::Either::First(transfer) => transfer,
                embassy_futures::select::Either::Second(()) => return,
            };
            let (ch, writer) = match transfer.channel {
                UnitChannel::Control => ("ctrl", &mut control_writer),
                UnitChannel::Data => ("data", &mut data_writer),
            };
            let start = Instant::now();
            match embassy_time::with_timeout(
                Duration::from_secs(10),
                writer.send(stack, &transfer.bytes),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    error!("L2CAP send failed [{}]: {:?}", ch, defmt::Debug2Format(&e));
                    shutdown.signal(());
                    return;
                }
                Err(_) => warn!("L2CAP send timeout [{}]; transfer dropped", ch),
            }
            let elapsed = Instant::now() - start;
            if elapsed >= Duration::from_millis(100) {
                warn!("L2CAP send [{}] took {} ms", ch, elapsed.as_millis());
            }
        }
    };

    let ctrl_rx_fut = async {
        let mut rx_buf = [0u8; MAX_RELAYED_TRANSFER];
        loop {
            match control_reader.receive(stack, &mut rx_buf).await {
                Ok(len) => {
                    if let Some(transfer) =
                        unit_transfer(target.into_inner(), UnitChannel::Control, &rx_buf[..len])
                    {
                        if let Some(generation) = crate::usb::configured_generation() {
                            device_packets.control.send((transfer, generation)).await;
                        }
                    }
                }
                Err(e) => {
                    error!("L2CAP control receive error: {:?}", defmt::Debug2Format(&e));
                    shutdown.signal(());
                    return;
                }
            }
        }
    };

    let data_rx_fut = async {
        let mut rx_buf = [0u8; MAX_RELAYED_TRANSFER];
        loop {
            match data_reader.receive(stack, &mut rx_buf).await {
                Ok(len) => {
                    let Some(transfer) =
                        unit_transfer(target.into_inner(), UnitChannel::Data, &rx_buf[..len])
                    else {
                        continue;
                    };
                    let Some(generation) = crate::usb::configured_generation() else {
                        continue;
                    };
                    if device_packets
                        .data
                        .try_send((transfer, generation))
                        .is_err()
                    {
                        let c = DROPPED_DATA_TO_HOST.fetch_add(1, Ordering::AcqRel) + 1;
                        if c % 64 == 0 {
                            warn!("Dropped {} data transfers to host (channel full)", c);
                        }
                    }
                }
                Err(e) => {
                    error!("L2CAP data receive error: {:?}", defmt::Debug2Format(&e));
                    shutdown.signal(());
                    return;
                }
            }
        }
    };

    let conn_fut = async {
        loop {
            match conn.next().await {
                trouble_host::prelude::ConnectionEvent::Disconnected { reason } => {
                    let c = DISCONNECT_COUNT.fetch_add(1, Ordering::AcqRel) + 1;
                    info!("Disconnected: {:?} (total={})", reason, c);
                    shutdown.signal(());
                    return reason;
                }
                trouble_host::prelude::ConnectionEvent::PhyUpdated { tx_phy, rx_phy } => {
                    info!("PHY updated tx={:?} rx={:?}", tx_phy, rx_phy);
                }
                trouble_host::prelude::ConnectionEvent::PairingComplete {
                    security_level,
                    bond,
                } => {
                    info!("Pairing complete: {:?}", security_level);
                    if let Some(bi) = bond {
                        let bd = crate::ble::security::bonddata_from_info(&bi);
                        info!("Storing bond for {:02x}", bd.bd_addr);
                        crate::ble::security::BOND_COMMANDS
                            .send(crate::ble::security::BondCommand::Store(bd))
                            .await;
                    }
                }
                trouble_host::prelude::ConnectionEvent::PairingFailed(err) => {
                    error!("Pairing failed: {:?}", err);
                }
                _ => {}
            }
        }
    };

    // Usually conn_fut finishes first, on disconnect.
    use embassy_futures::select::select4;
    let _ = select4(tx_fut, ctrl_rx_fut, data_rx_fut, conn_fut).await;
}

/// Wraps one SDU for the host. The dongle checks the length against the relay limit and nothing
/// else.
fn unit_transfer(unit: [u8; 6], channel: UnitChannel, sdu: &[u8]) -> Option<Transfer> {
    if sdu.is_empty() {
        return None;
    }
    let Ok(bytes) = heapless::Vec::from_slice(sdu) else {
        error!(
            "L2CAP SDU of {} bytes exceeds the {} byte relay limit",
            sdu.len(),
            MAX_RELAYED_TRANSFER
        );
        return None;
    };
    Some(Transfer {
        unit,
        channel,
        bytes,
    })
}
