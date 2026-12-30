//! The dongle's side of its Bluetooth links: securing them, the form bonds take in flash, the
//! interval of a tracker, and the Hello exchange with a marker control board. The dongle firmware
//! and `firmware/ble-sim` share it, so the simulation pairs and reconnects with the code that
//! ships.

#![no_std]

use bt_hci::cmd::le::{
    LeAddDeviceToFilterAcceptList, LeClearFilterAcceptList, LeConnectionRateRequest,
    LeSetScanEnable, LeSetScanParams,
};
use bt_hci::controller::ControllerCmdSync;
use dongle_link::Radio;
use dongle_link::airtime::{FIRST_INTERVAL, TRACKER_INTERVAL, TURN};
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_time::{Duration, Timer, with_timeout};
use odyssey_protocol::FirmwareVersion;
use odyssey_protocol::accessory::Error;
use odyssey_protocol::control::BondEntry;
use odyssey_protocol::marker_control::{HELLO_UUID, MAX_OTA_WRITE};
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::rpc::{single_reply, tracker_endpoints};
use odyssey_protocol::v1::{
    DeviceKind, HostHello, HostMsg, MAX_HELLO_TRANSFER, MAX_OTA_FRAME, Request,
};
use trouble_host::prelude::{
    Address, BdAddr, BleHostError, BondInformation, Characteristic, ConnectRateParams, Connection,
    ConnectionEvent, Controller, GattClient, Identity, IdentityResolvingKey, LongTermKey,
    PacketPool, RequestedConnParams, ScanConfig, Scanner, SecurityLevel, ServiceHandle, Stack,
    Uuid,
};

/// How long one attempt to connect may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// [`odyssey_protocol::control::TRACKER_RETRY_PAUSE`] for this crate's clock.
pub const RETRY_PAUSE: Duration =
    Duration::from_secs(odyssey_protocol::control::TRACKER_RETRY_PAUSE.as_secs());
/// How long a marker board may take to pair or encrypt, once it is its turn.
pub const SECURITY_TIMEOUT: Duration = Duration::from_secs(15);
/// The dongle gives up a link on which it hears nothing for this long.
const SUPERVISION_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for [`close`].
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// What the host stack needs to put a scan or connect command it was told to cancel through to the
/// controller, which refuses to scan and connect at the same time.
const SETTLE: Duration = Duration::from_millis(5);
/// Pause after the controller refused to scan.
const SCAN_RETRY: Duration = Duration::from_millis(500);

/// Scans until a connect is due, lends it the radio and returns when its turn is over. Call this
/// in a loop. The host stack's event handler gets the reports.
///
/// # Errors
///
/// When the scan could not start. Connects still get their turns.
pub async fn scan_between_connects<C, P, M>(
    scanner: &mut Scanner<'_, '_, C, P>,
    radio: &Radio<M>,
) -> Result<(), BleHostError<C::Error>>
where
    C: Controller
        + ControllerCmdSync<LeSetScanParams>
        + ControllerCmdSync<LeSetScanEnable>
        + ControllerCmdSync<LeClearFilterAcceptList>
        + ControllerCmdSync<LeAddDeviceToFilterAcceptList>,
    P: PacketPool,
    M: RawMutex,
{
    let config = ScanConfig {
        active: true,
        ..Default::default()
    };
    let (due, result) = match scanner.scan(&config).await {
        Ok(session) => {
            let due = radio.next().await;
            drop(session);
            (Some(due), Ok(()))
        }
        Err(error) => (
            with_timeout(SCAN_RETRY, radio.next()).await.ok(),
            Err(error),
        ),
    };
    if let Some(due) = due {
        Timer::after(SETTLE).await;
        radio.lend(due).await;
        Timer::after(SETTLE).await;
    }
    result
}

/// How often a link that has to wait for its turn asks for security again.
const TURN_POLL: Duration = Duration::from_millis(20);

/// Encrypts the link with the key stored for its peer, or pairs if there is none or the peer
/// refuses it. Returns the security level and the new bond, if this made one.
///
/// trouble-host secures one link at a time and refuses the others until that one is done or has
/// closed, without a way to wait for it. So this keeps asking, and `timeout` starts when the
/// link gets its turn.
///
/// # Errors
///
/// [`Error::Security`] when securing the link fails, [`Error::Timeout`] when the peer takes too
/// long, and [`Error::Disconnected`] when the link drops first.
pub async fn encrypt<P: PacketPool>(
    conn: &Connection<'_, P>,
    timeout: Duration,
) -> Result<(SecurityLevel, Option<BondInformation>), Error> {
    let outcome = async {
        loop {
            match conn.next().await {
                ConnectionEvent::PairingComplete {
                    security_level,
                    bond,
                } => return Ok((security_level, bond)),
                ConnectionEvent::PairingFailed(_) => return Err(Error::Security),
                ConnectionEvent::Disconnected { .. } => return Err(Error::Disconnected),
                _ => {}
            }
        }
    };
    let turn = async {
        loop {
            match conn.request_security() {
                Ok(()) => break,
                Err(trouble_host::Error::InvalidState) => Timer::after(TURN_POLL).await,
                Err(_) => return Error::Security,
            }
        }
        Timer::after(timeout).await;
        Error::Timeout
    };
    match select(outcome, turn).await {
        Either::First(result) => result,
        Either::Second(error) => Err(error),
    }
}

/// How a link to a tracker starts.
#[must_use]
pub fn tracker_params() -> RequestedConnParams {
    RequestedConnParams {
        min_connection_interval: Duration::from_micros(FIRST_INTERVAL.into()),
        max_connection_interval: Duration::from_micros(FIRST_INTERVAL.into()),
        max_latency: 0,
        min_event_length: Duration::from_ticks(0),
        max_event_length: Duration::from_ticks(0),
        supervision_timeout: SUPERVISION_TIMEOUT,
    }
}

/// Asks for [`TRACKER_INTERVAL`] on the link to a tracker.
/// [`ConnectionEvent::ConnectionRateChanged`] reports the change.
///
/// # Errors
///
/// When the controller or the tracker does not support it, such as a tracker with older
/// firmware. The link then keeps [`FIRST_INTERVAL`]. If the controller has to ask the tracker
/// first, it only drops the request, without an error here.
pub async fn shorten_interval<C, P>(
    stack: &Stack<'_, C, P>,
    conn: &Connection<'_, P>,
) -> Result<(), BleHostError<C::Error>>
where
    C: Controller + ControllerCmdSync<LeConnectionRateRequest>,
    P: PacketPool,
{
    let params = ConnectRateParams {
        min_connection_interval: Duration::from_micros(TRACKER_INTERVAL.into()),
        max_connection_interval: Duration::from_micros(TRACKER_INTERVAL.into()),
        subrate_min: 1,
        subrate_max: 1,
        max_latency: 0,
        continuation_number: 0,
        supervision_timeout: SUPERVISION_TIMEOUT,
        // The shortest that Bluetooth allows. Zero is an invalid value here.
        min_ce_length: Duration::from_micros(125),
        max_ce_length: Duration::from_micros(TURN.into()),
    };
    conn.request_connection_rate(stack, &params).await
}

/// Pairs with the board when `enroll`, otherwise re-encrypts the link with `known`.
///
/// Returns the new bond after enrolling, for the caller to persist, and `None` after
/// re-encrypting.
///
/// Enrolling makes the host stack forget the board first. With a bond it would encrypt the link
/// again instead of pairing, and the board only ends its enrollment for a new bond. If enrolling
/// fails, [`restore_bond`] puts the stored one back.
///
/// # Errors
///
/// [`Error::Security`] when pairing fails, leaves the link unencrypted or yields a bond other
/// than `known`. Otherwise as [`encrypt`].
pub async fn secure<C: Controller, P: PacketPool>(
    stack: &Stack<'_, C, P>,
    conn: &Connection<'_, P>,
    enroll: bool,
    known: Option<&BondEntry>,
    timeout: Duration,
) -> Result<Option<BondEntry>, Error> {
    if !enroll && known.is_none() {
        return Err(Error::Security);
    }
    if enroll {
        forget(stack, conn.peer_address().addr).map_err(|_| Error::Security)?;
    }
    conn.set_bondable(enroll).map_err(|_| Error::Security)?;
    let (security_level, bond) = encrypt(conn, timeout).await?;
    if security_level == SecurityLevel::NoEncryption {
        return Err(Error::Security);
    }
    let Some(bond) = bond else {
        return if enroll {
            Err(Error::Security)
        } else {
            Ok(None)
        };
    };
    let entry = bond_entry(&bond);
    let same = known.is_some_and(|known| known.ltk == entry.ltk && known.bd_addr == entry.bd_addr);
    match (entry.is_bonded, enroll) {
        (true, true) => Ok(Some(entry)),
        (true, false) if same => Ok(None),
        _ => Err(Error::Security),
    }
}

/// Closes the link and returns once the controller has closed it, dropping any other event. The
/// peer advertises again only after that.
///
/// `Connection::is_connected` cannot tell, because it turns false as soon as a disconnect is
/// requested.
pub async fn close<P: PacketPool>(conn: &Connection<'_, P>) {
    if conn.is_connected() {
        conn.disconnect();
        while !matches!(conn.next().await, ConnectionEvent::Disconnected { .. }) {}
    }
}

/// What a marker board reported in its Hello.
#[derive(Clone, Debug)]
pub struct Negotiated {
    /// The board speaks another protocol version and only takes updates.
    pub update_only: bool,
    /// Largest OTA frame in bytes the link carries.
    pub ota_frame: u16,
    pub firmware_version: FirmwareVersion,
}

/// Exchanges Hello with the board, which accepts no other write before it.
///
/// # Errors
///
/// [`Error::Gatt`] when the exchange fails, or when the board can neither be controlled nor
/// updated.
pub async fn negotiate<C: Controller, P: PacketPool, const MAX: usize>(
    client: &GattClient<'_, C, P, MAX>,
    service: &ServiceHandle,
) -> Result<Negotiated, Error> {
    let characteristic: Characteristic<u8> = client
        .characteristic_by_uuid(service, &Uuid::from(u128::from_be_bytes(HELLO_UUID)))
        .await
        .map_err(|_| Error::Gatt)?;
    let mut request = [0; MAX_HELLO_TRANSFER];
    let mut writer = Writer::new(&mut request, MAX_HELLO_TRANSFER);
    writer
        .push(&HostMsg::Request {
            id: 1,
            body: Request::Hello(HostHello::TO_MARKER_BOARD),
        })
        .map_err(|_| Error::Gatt)?;
    client
        .write_characteristic(&characteristic, writer.finish())
        .await
        .map_err(|_| Error::Gatt)?;

    let mut response = [0; MAX_HELLO_TRANSFER];
    let len = client
        .read_characteristic(&characteristic, &mut response)
        .await
        .map_err(|_| Error::Gatt)?;
    let Some(Ok(hello)) = single_reply::<tracker_endpoints::HelloEp>(&response[..len], 1) else {
        return Err(Error::Gatt);
    };
    if hello.kind != DeviceKind::MarkerBoard {
        return Err(Error::Gatt);
    }
    let update_only = !hello.protocol_compatibility().is_eq();
    if update_only && hello.ota_revision != odyssey_protocol::OTA_PROTOCOL_REVISION {
        return Err(Error::Gatt);
    }
    Ok(Negotiated {
        update_only,
        ota_frame: hello
            .max_message
            .clamp(MAX_OTA_WRITE as u16, MAX_OTA_FRAME as u16),
        firmware_version: hello.firmware_version,
    })
}

/// Makes the host stack forget every bond with `address`.
///
/// # Errors
///
/// When the stack does not remove a bond it has.
pub fn forget<C: Controller, P: PacketPool>(
    stack: &Stack<'_, C, P>,
    address: BdAddr,
) -> Result<(), trouble_host::Error> {
    while let Some(identity) = stack.with_bond_information(|bonds| {
        bonds
            .iter()
            .find(|bond| bond.identity.addr.addr == address)
            .map(|bond| bond.identity)
    }) {
        stack.remove_bond_information(identity)?;
    }
    Ok(())
}

/// Puts the stored bond with `address` back in the host stack, or none. A session can leave
/// another one there, such as the bond of a pairing that was refused.
///
/// # Errors
///
/// When the stack does not remove a bond it has, or has no room for `saved`.
pub fn restore_bond<C: Controller, P: PacketPool>(
    stack: &Stack<'_, C, P>,
    address: BdAddr,
    saved: Option<&BondEntry>,
) -> Result<(), trouble_host::Error> {
    forget(stack, address)?;
    if let Some(bond) = saved {
        stack.add_bond_information(bond_information(bond))?;
    }
    Ok(())
}

/// Converts a trouble-host bond into the form persisted in flash.
pub fn bond_entry(info: &BondInformation) -> BondEntry {
    BondEntry {
        bd_addr: info.identity.addr.addr.into_inner(),
        ltk: info.ltk.to_le_bytes(),
        security_level: match info.security_level {
            SecurityLevel::NoEncryption => 0,
            SecurityLevel::Encrypted => 1,
            SecurityLevel::EncryptedAuthenticated => 2,
        },
        is_bonded: info.is_bonded,
        irk: info.identity.irk.map(|irk| irk.to_le_bytes()),
    }
}

/// Converts a persisted bond back into trouble-host's form. An unknown `security_level` maps to
/// `NoEncryption`.
pub fn bond_information(entry: &BondEntry) -> BondInformation {
    BondInformation {
        identity: Identity {
            // Persisted bonds keep no address kind. Every Odyssey unit advertises a random
            // static address.
            addr: Address::random(entry.bd_addr),
            irk: entry.irk.and_then(IdentityResolvingKey::from_le_bytes),
        },
        security_level: match entry.security_level {
            1 => SecurityLevel::Encrypted,
            2 => SecurityLevel::EncryptedAuthenticated,
            _ => SecurityLevel::NoEncryption,
        },
        is_bonded: entry.is_bonded,
        ltk: LongTermKey::from_le_bytes(entry.ltk),
    }
}
