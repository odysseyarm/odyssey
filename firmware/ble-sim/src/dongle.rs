//! The dongle's timeline. Each step logs one line when it holds:
//!
//! 1. Enroll the board and reconnect on the bond.
//! 2. A stranger tries to pair after enrollment closed and is refused. The owner still connects.
//! 3. While the board has no power, a connect attempt takes its whole timeout. Once power is back,
//!    the bond still works.
//! 4. Reboot: rebuild the host stack from the stored bond, as dongle-fw boots, and reconnect.
//! 5. Set the mode to On and back to Auto, then let a demand lapse.
//! 6. Update the board and confirm the trial.
//! 7. After the board's bond is cleared, the old bond is refused and enrolling works again.
//!
//! [`run_two`] secures two boards at the same time instead, and [`run_busy`] finds and connects to
//! a board between connects to trackers that are off.

use dongle_link::Radio;
use embassy_futures::join::join;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use odyssey_protocol::accessory::Error;
use odyssey_protocol::control::{BondEntry, ble_address};
use odyssey_protocol::marker_control::{
    DEMAND_UUID, LEASE_MILLIS, MODE_UUID, Mode, OTA_UUID, OTA_WINDOW, SERVICE_UUID,
};
use odyssey_protocol::ota::{Code, Crc32, Image, MAX_FRAME, Request, STATUS_LEN, Status};
use trouble_host::prelude::{
    Address, Characteristic, ConnectConfig, Connection, ConnectionEvent, Controller,
    DefaultPacketPool, EventHandler, GattClient, HostResources, IdentityResolvingKey,
    LeAdvReportsIter, RequestedConnParams, ScanConfig, Scanner, ServiceHandle, Stack, Uuid,
};

use crate::bsim::unix::UnixTransport;
use crate::{
    BOND_CLEAR_SECS, HostController, MARKER_SERIAL, POWER_OFF_SECS, POWER_ON_SECS,
    SECOND_MARKER_SERIAL, controller,
};

/// Random static addresses: top two bits set (Core v5.4 Vol 6 Part B 1.3.2.1).
const DONGLE_ADDRESS: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0xc0];
const STRANGER_ADDRESS: [u8; 6] = [0x03, 0x00, 0x00, 0x00, 0x00, 0xc0];
const DONGLE_IRK: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
/// dongle-fw's limit on one connect attempt.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Trackers that never answer.
const ABSENT_TRACKERS: [[u8; 6]; 2] = [
    [0x11, 0x00, 0x00, 0x00, 0x00, 0xc0],
    [0x12, 0x00, 0x00, 0x00, 0x00, 0xc0],
];
/// One attempt that times out and one scan, with some margin.
const FIND_TIMEOUT: Duration = Duration::from_secs(13);
/// dongle-fw's limit on securing a marker.
const SECURITY_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// A link whose board reset without disconnecting ends at trouble-host's 8 s supervision timeout.
const LINK_LAPSE: Duration = Duration::from_secs(9);

type Client<'a, C> = GattClient<'a, C, DefaultPacketPool, 4>;

pub(crate) async fn run(transport: &UnixTransport, privacy: bool) {
    ble_crypto::init([2; 32]);
    match timeline(transport, privacy).await {
        Ok(()) => log::info!("[dongle] PASS"),
        Err(error) => log::error!("[dongle] FAIL: {error}"),
    }
}

async fn timeline(transport: &UnixTransport, privacy: bool) -> Result<(), Error> {
    let bond = boot(transport, DONGLE_ADDRESS, privacy, None, async |stack| {
        let bond = enroll(stack).await?;
        log::info!("[dongle] enrolled");
        claim(stack, &bond).await?;
        log::info!("[dongle] reconnected with bond");
        Ok(bond)
    })
    .await?;

    boot(transport, STRANGER_ADDRESS, false, None, async |stack| {
        refused(enroll(stack).await)
    })
    .await?;
    log::info!("[dongle] stranger refused");

    boot(
        transport,
        DONGLE_ADDRESS,
        privacy,
        Some(&bond),
        async |stack| {
            claim(stack, &bond).await?;
            log::info!("[dongle] owner kept");

            Timer::at(Instant::from_secs(POWER_OFF_SECS + 2)).await;
            let start = Instant::now();
            let attempt = claim(stack, &bond).await;
            if attempt != Err(Error::Timeout) || start.elapsed() < CONNECT_TIMEOUT {
                log::error!("[dongle] unpowered board gave {attempt:?}");
                return Err(Error::Gatt);
            }
            log::info!("[dongle] unpowered board timed out");

            Timer::at(Instant::from_secs(POWER_ON_SECS + 2)).await;
            claim(stack, &bond).await?;
            log::info!("[dongle] reconnected after marker reboot");
            Ok(())
        },
    )
    .await?;

    boot(
        transport,
        DONGLE_ADDRESS,
        privacy,
        Some(&bond),
        async |stack| {
            claim(stack, &bond).await?;
            log::info!("[dongle] reconnected after dongle reboot");
            for mode in [Mode::On, Mode::Auto] {
                session(stack, &bond, async |client, service, _| {
                    write(client, service, MODE_UUID, mode as u8).await?;
                    expect(client, service, MODE_UUID, mode as u8).await
                })
                .await?;
                log::info!("[dongle] mode {mode:?}");
            }
            session(stack, &bond, async |client, service, _| {
                write(client, service, DEMAND_UUID, 1).await?;
                expect(client, service, DEMAND_UUID, 1).await?;
                Timer::after_millis(LEASE_MILLIS + 1000).await;
                expect(client, service, DEMAND_UUID, 0).await
            })
            .await?;
            log::info!("[dongle] demand lapsed");

            session(stack, &bond, stage).await?;
            log::info!("[dongle] update staged and committed");
            Timer::after(LINK_LAPSE).await;
            session(stack, &bond, confirm).await?;
            log::info!("[dongle] update confirmed");

            Timer::at(Instant::from_secs(BOND_CLEAR_SECS + 3)).await;
            refused(claim(stack, &bond).await)?;
            log::info!("[dongle] cleared bond refused");
            let bond = enroll(stack).await?;
            claim(stack, &bond).await?;
            log::info!("[dongle] enrolled again");
            Ok(())
        },
    )
    .await
}

/// Connects to two boards and starts a session on both links at once, as when both come back in
/// range.
pub(crate) async fn run_two(transport: &UnixTransport) {
    ble_crypto::init([2; 32]);
    let boards =
        [MARKER_SERIAL, SECOND_MARKER_SERIAL].map(|serial| Address::random(ble_address(serial)));
    let result = boot(transport, DONGLE_ADDRESS, false, None, async |stack| {
        let mut bonds = [None, None];
        for step in ["both enrolled", "both reconnected with bonds"] {
            let first = connect(stack, boards[0]).await?;
            let second = connect(stack, boards[1]).await?;
            // The demand write in `operate` passes only if the board knows this owner.
            let (a, b) = join(
                operate(stack, &first, bonds[0].as_ref(), async |_, _, _| Ok(())),
                operate(stack, &second, bonds[1].as_ref(), async |_, _, _| Ok(())),
            )
            .await;
            let (a, b) = (a?.0, b?.0);
            log::info!("[dongle] {step}");
            bonds = [a.or(bonds[0]), b.or(bonds[1])];
            join(marker_link::close(&first), marker_link::close(&second)).await;
        }

        // Give up on the first board while it holds the turn. The second goes on once that link
        // has closed.
        let first = connect(stack, boards[0]).await?;
        let second = connect(stack, boards[1]).await?;
        let abandoned = marker_link::secure(&first, false, bonds[0].as_ref(), Duration::MIN).await;
        if !matches!(abandoned, Err(Error::Timeout)) {
            log::error!("[dongle] abandoned board gave {abandoned:?}");
            return Err(Error::Security);
        }
        first.disconnect();
        operate(stack, &second, bonds[1].as_ref(), async |_, _, _| Ok(())).await?;
        log::info!("[dongle] second reconnected after the first was abandoned");
        Ok(())
    })
    .await;
    match result {
        Ok(()) => log::info!("[dongle] PASS"),
        Err(error) => log::error!("[dongle] FAIL: {error}"),
    }
}

/// Finds the board by scanning, enrolls it and comes back to it, while two trackers that are off
/// keep trying to connect.
pub(crate) async fn run_busy(transport: &UnixTransport) {
    ble_crypto::init([2; 32]);
    let radio = Radio::<NoopRawMutex>::new();
    let result = boot(transport, DONGLE_ADDRESS, false, None, async |stack| {
        let scan = async {
            let mut central = stack.central();
            let mut scanner = Scanner::new(&mut central);
            loop {
                if let Err(error) = marker_link::scan_between_connects(&mut scanner, &radio).await {
                    log::error!("[dongle] scan refused: {error:?}");
                    return Error::Unsupported;
                }
            }
        };
        let tracker = async |address| {
            loop {
                let turn = radio.turn(false).await;
                let _ = connect(stack, Address::random(address)).await;
                drop(turn);
                // dongle-fw's pause between attempts.
                Timer::after(Duration::from_secs(5)).await;
            }
        };
        let board = async {
            let address = Address::random(ble_address(MARKER_SERIAL));
            let mut bond = None;
            for step in ["found and enrolled", "found and reconnected"] {
                // Leave the trackers time to take the radio first.
                Timer::after(Duration::from_secs(1)).await;
                BOARD_HEARD.reset();
                with_timeout(FIND_TIMEOUT, BOARD_HEARD.wait())
                    .await
                    .map_err(|_| Error::UnknownPeer)?;
                let turn = with_timeout(CONNECT_TIMEOUT, radio.turn(true))
                    .await
                    .map_err(|_| Error::Busy)?;
                let conn = connect(stack, address).await?;
                drop(turn);
                let (new, ()) =
                    operate(stack, &conn, bond.as_ref(), async |_, _, _| Ok(())).await?;
                bond = new.or(bond);
                log::info!("[dongle] {step}");
                marker_link::close(&conn).await;
            }
            Ok(())
        };
        let trackers = join(tracker(ABSENT_TRACKERS[0]), tracker(ABSENT_TRACKERS[1]));
        match select3(scan, trackers, board).await {
            Either3::First(error) => Err(error),
            Either3::Second(((), ())) => Err(Error::Disconnected),
            Either3::Third(result) => result,
        }
    })
    .await;
    match result {
        Ok(()) => log::info!("[dongle] PASS"),
        Err(error) => log::error!("[dongle] FAIL: {error}"),
    }
}

/// Fires for every advertisement of the board, which only a running scan reports.
static BOARD_HEARD: Signal<CriticalSectionRawMutex, ()> = Signal::new();

struct Reports;

impl EventHandler for Reports {
    fn on_adv_reports(&self, reports: LeAdvReportsIter<'_>) {
        let board = ble_address(MARKER_SERIAL);
        if reports
            .flatten()
            .any(|report| report.addr.into_inner() == board)
        {
            BOARD_HEARD.signal(());
        }
    }
}

/// Passes only a refusal. The board may drop the link before the pairing failure arrives.
fn refused<T>(result: Result<T, Error>) -> Result<(), Error> {
    match result {
        Err(Error::Security | Error::Disconnected) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(Error::Security),
    }
}

/// Runs `scenario` on a host stack that starts from `stored`, as dongle-fw loads its accessory
/// bonds at boot.
async fn boot<T>(
    transport: &UnixTransport,
    address: [u8; 6],
    privacy: bool,
    stored: Option<&BondEntry>,
    scenario: impl AsyncFnOnce(&Stack<'_, HostController<'_>, DefaultPacketPool>) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut resources: HostResources<DefaultPacketPool, 2, 8> = HostResources::new();
    let mut builder = trouble_host::new(controller(transport), &mut resources)
        .set_random_address(Address::random(address));
    if privacy {
        let irk = IdentityResolvingKey::new(DONGLE_IRK).ok_or(Error::Security)?;
        builder = builder.enable_privacy(irk);
    }
    let stack = builder.build();
    if let Some(bond) = stored {
        stack
            .add_bond_information(marker_link::bond_information(bond))
            .map_err(|_| Error::BondStorage)?;
    }
    let mut runner = stack.runner();
    match select(runner.run_with_handler(&Reports), scenario(&stack)).await {
        Either::First(_) => Err(Error::Disconnected),
        Either::Second(result) => result,
    }
}

async fn enroll<C: Controller>(
    stack: &Stack<'_, C, DefaultPacketPool>,
) -> Result<BondEntry, Error> {
    let (bond, ()) = link(stack, None, async |_, _, _| Ok(())).await?;
    bond.ok_or(Error::Security)
}

/// Connects on the bond, proves it with the demand write every session starts with, and leaves.
async fn claim<C: Controller>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    bond: &BondEntry,
) -> Result<(), Error> {
    session(stack, bond, async |_, _, _| Ok(())).await
}

async fn session<C: Controller, T>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    bond: &BondEntry,
    operation: impl AsyncFnOnce(&Client<'_, C>, &ServiceHandle, usize) -> Result<T, Error>,
) -> Result<T, Error> {
    let (_, value) = link(stack, Some(bond), operation).await?;
    Ok(value)
}

async fn connect<'s, C: Controller>(
    stack: &'s Stack<'_, C, DefaultPacketPool>,
    board: Address,
) -> Result<Connection<'s, DefaultPacketPool>, Error> {
    let config = ConnectConfig {
        connect_params: RequestedConnParams {
            min_connection_interval: Duration::from_millis(30),
            max_connection_interval: Duration::from_millis(50),
            ..Default::default()
        },
        scan_config: ScanConfig {
            filter_accept_list: &[board],
            ..Default::default()
        },
    };
    with_timeout(CONNECT_TIMEOUT, stack.central().connect(&config))
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Disconnected)
}

/// One accessory session as dongle-fw's `accessory_session` runs it: connect, secure (enrolling
/// without a `known` bond), operate, disconnect, and put the stored bond back in the stack.
async fn link<C: Controller, T>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    known: Option<&BondEntry>,
    operation: impl AsyncFnOnce(&Client<'_, C>, &ServiceHandle, usize) -> Result<T, Error>,
) -> Result<(Option<BondEntry>, T), Error> {
    let board = Address::random(ble_address(MARKER_SERIAL));
    let conn = connect(stack, board).await?;
    let result = operate(stack, &conn, known, operation).await;
    // dongle-fw waits this long and then gives the slot up either way.
    let _ = with_timeout(Duration::from_secs(3), marker_link::close(&conn)).await;

    while let Some(identity) = stack.with_bond_information(|bonds| {
        bonds
            .iter()
            .find(|bond| bond.identity.addr.addr == board.addr)
            .map(|bond| bond.identity)
    }) {
        stack
            .remove_bond_information(identity)
            .map_err(|_| Error::BondStorage)?;
    }
    let enrolled = result.as_ref().ok().and_then(|(bond, _)| bond.as_ref());
    if let Some(bond) = enrolled.or(known) {
        stack
            .add_bond_information(marker_link::bond_information(bond))
            .map_err(|_| Error::BondStorage)?;
    }
    result
}

async fn operate<C: Controller, T>(
    stack: &Stack<'_, C, DefaultPacketPool>,
    conn: &Connection<'_, DefaultPacketPool>,
    known: Option<&BondEntry>,
    operation: impl AsyncFnOnce(&Client<'_, C>, &ServiceHandle, usize) -> Result<T, Error>,
) -> Result<(Option<BondEntry>, T), Error> {
    let bond = marker_link::secure(conn, known.is_none(), known, SECURITY_TIMEOUT).await?;
    let client = with_timeout(IO_TIMEOUT, Client::new(stack, conn))
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Gatt)?;
    let run = async {
        let services = client
            .services_by_uuid(&Uuid::from(u128::from_be_bytes(SERVICE_UUID)))
            .await
            .map_err(|_| Error::Gatt)?;
        let service = services.first().ok_or(Error::InvalidProfile)?;
        let board = marker_link::negotiate(&client, service).await?;
        if board.update_only {
            return Err(Error::Unsupported);
        }
        write(&client, service, DEMAND_UUID, 0)
            .await
            .map_err(|_| Error::Security)?;
        operation(&client, service, usize::from(board.ota_frame)).await
    };
    let events = async {
        loop {
            if let ConnectionEvent::Disconnected { .. } = conn.next().await {
                return Error::Disconnected;
            }
        }
    };
    match select3(events, client.task(), run).await {
        Either3::First(error) => Err(error),
        Either3::Second(_) => Err(Error::Gatt),
        Either3::Third(result) => Ok((bond, result?)),
    }
}

async fn characteristic<C: Controller>(
    client: &Client<'_, C>,
    service: &ServiceHandle,
    uuid: [u8; 16],
) -> Result<Characteristic<u8>, Error> {
    client
        .characteristic_by_uuid(service, &Uuid::from(u128::from_be_bytes(uuid)))
        .await
        .map_err(|_| Error::Gatt)
}

async fn write<C: Controller>(
    client: &Client<'_, C>,
    service: &ServiceHandle,
    uuid: [u8; 16],
    value: u8,
) -> Result<(), Error> {
    let characteristic = characteristic(client, service, uuid).await?;
    client
        .write_characteristic(&characteristic, &[value])
        .await
        .map_err(|_| Error::Gatt)
}

async fn expect<C: Controller>(
    client: &Client<'_, C>,
    service: &ServiceHandle,
    uuid: [u8; 16],
    value: u8,
) -> Result<(), Error> {
    let characteristic = characteristic(client, service, uuid).await?;
    let mut read = [0; 1];
    client
        .read_characteristic(&characteristic, &mut read)
        .await
        .map_err(|_| Error::Gatt)?;
    if read == [value] {
        return Ok(());
    }
    log::error!("[dongle] board reports {read:?}, expected {value}");
    Err(Error::Gatt)
}

/// The smallest kind of image the board accepts: vectors inside its flash and RAM
/// (`memory-marker-control-board.kdl`), the `OTA5` tail and a length of 4 modulo 8.
fn image() -> Vec<u8> {
    let mut image: Vec<u8> = (0..10_236_u32).map(|n| (n % 251) as u8).collect();
    image[..4].copy_from_slice(&0x2001_0000_u32.to_le_bytes());
    image[4..8].copy_from_slice(&0x0001_1101_u32.to_le_bytes());
    let tail = image.len() - 4;
    image[tail..].copy_from_slice(b"OTA5");
    image
}

/// Sends an image with the window of unacknowledged writes the hub uses, then commits it. The
/// board resets at once, so the commit's reply may not arrive. [`confirm`] is the proof.
async fn stage<C: Controller>(
    client: &Client<'_, C>,
    service: &ServiceHandle,
    frame: usize,
) -> Result<(), Error> {
    let ota = characteristic(client, service, OTA_UUID).await?;
    let image = image();
    let mut crc = Crc32::new();
    crc.update(&image);
    let begin = Request::Begin {
        image: Image::Application,
        size: image.len() as u32,
        crc32: crc.finish(),
    };
    control(client, &ota, begin, Code::Ok).await?;
    let mut receipts = client
        .subscribe(&ota, false)
        .await
        .map_err(|_| Error::Gatt)?;
    // A data frame is 5 bytes of header and a multiple of the 4-byte flash word.
    let chunk = (frame - 5) & !3;
    let mut offset = 0;
    for window in image.chunks(chunk * OTA_WINDOW) {
        for data in window.chunks(chunk) {
            let mut buffer = [0; MAX_FRAME];
            let len = Request::Data { offset, data }
                .encode(&mut buffer)
                .map_err(|_| Error::Gatt)?;
            client
                .write_characteristic_without_response(&ota, &buffer[..len])
                .await
                .map_err(|_| Error::Gatt)?;
            offset += data.len() as u32;
        }
        for _ in window.chunks(chunk) {
            let receipt = with_timeout(IO_TIMEOUT, receipts.next())
                .await
                .map_err(|_| Error::Timeout)?;
            check(receipt.as_ref(), Code::Ok)?;
        }
    }
    log::info!("[dongle] sent {offset} bytes in frames of {frame}");
    let _ = select(
        control(client, &ota, Request::Commit, Code::Ok),
        Timer::after_millis(500),
    )
    .await;
    Ok(())
}

async fn confirm<C: Controller>(
    client: &Client<'_, C>,
    service: &ServiceHandle,
    _frame: usize,
) -> Result<(), Error> {
    let ota = characteristic(client, service, OTA_UUID).await?;
    control(client, &ota, Request::Query, Code::AwaitingConfirmation).await?;
    control(client, &ota, Request::Confirm, Code::Ok).await
}

async fn control<C: Controller>(
    client: &Client<'_, C>,
    ota: &Characteristic<u8>,
    request: Request<'_>,
    expected: Code,
) -> Result<(), Error> {
    let mut buffer = [0; MAX_FRAME];
    let len = request.encode(&mut buffer).map_err(|_| Error::Gatt)?;
    client
        .write_characteristic(ota, &buffer[..len])
        .await
        .map_err(|_| Error::Gatt)?;
    let mut status = [0; STATUS_LEN];
    client
        .read_characteristic(ota, &mut status)
        .await
        .map_err(|_| Error::Gatt)?;
    check(&status, expected)
}

fn check(status: &[u8], expected: Code) -> Result<(), Error> {
    let status = Status::decode(status);
    if status.is_ok_and(|status| status.error == expected) {
        return Ok(());
    }
    log::error!("[dongle] board reports {status:?}, expected {expected:?}");
    Err(Error::Gatt)
}
