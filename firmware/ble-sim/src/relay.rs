//! The dongle's side of a tracker: it looks for one while a pairing is open and keeps the link to
//! its own, as `device_task.rs` in dongle-fw does.

use std::cell::{Cell, RefCell};

use dongle_link::advertisement::is_pairing_tracker;
use dongle_link::airtime::{LINK_PAYLOAD, LINK_PAYLOAD_MICROS};
use dongle_link::{Pairing, Radio};
use embassy_futures::join::join4;
use embassy_futures::select::{Either, select, select3};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer, with_timeout};
use marker_link::{CONNECT_TIMEOUT, RETRY_PAUSE, SECURITY_TIMEOUT};
use odyssey_protocol::control::{BondEntry, ble_address};
use odyssey_protocol::link::{PSM_CONTROL, PSM_DATA};
use trouble_host::prelude::{
    Address, ConnectConfig, Connection, ConnectionEvent, CreditFlowPolicy, DefaultPacketPool,
    EventHandler, HostResources, L2capChannel, L2capChannelConfig, LeAdvReportsIter, PhyKind,
    ScanConfig, Scanner, Stack,
};

use crate::bsim::unix::UnixTransport;
use crate::steps::{LEAD, PAIRING_WINDOW, SHARED_KEY_SECS, STEPS, Side, shared_key};
use crate::{DONGLE_ADDRESS, HostController, TRACKER_SERIAL, controller};

/// The largest message that the dongle relays.
const SDU: u16 = 244;

static PAIRING: Mutex<CriticalSectionRawMutex, RefCell<Pairing>> =
    Mutex::new(RefCell::new(Pairing::new()));
/// The tracker to connect to may have changed.
static RESTART: Signal<CriticalSectionRawMutex, ()> = Signal::new();

type DongleStack<'a> = Stack<'a, HostController<'a>, DefaultPacketPool>;

fn pairing<R>(f: impl FnOnce(&mut Pairing) -> R) -> R {
    PAIRING.lock(|pairing| f(&mut pairing.borrow_mut()))
}

struct Reports;

impl EventHandler for Reports {
    fn on_adv_reports(&self, reports: LeAdvReportsIter<'_>) {
        for report in reports.flatten() {
            if is_pairing_tracker(report.data)
                && pairing(|pairing| pairing.found(report.addr.into_inner()))
            {
                log::info!("[dongle] found a tracker");
                RESTART.signal(());
            }
        }
    }
}

/// The one tracker of this dongle.
#[derive(Default)]
struct Slot(Cell<Option<BondEntry>>);

pub(crate) async fn run(transport: &UnixTransport) {
    ble_crypto::init([2; 32]);
    let mut resources: HostResources<DefaultPacketPool, 2, 8> = HostResources::new();
    let stack = trouble_host::new(controller(transport), &mut resources)
        .set_random_address(Address::random(DONGLE_ADDRESS))
        .build();
    let mut runner = stack.runner();
    let radio = Radio::<NoopRawMutex>::new();
    let slot = Slot::default();
    let scan = async {
        let mut central = stack.central();
        let mut scanner = Scanner::new(&mut central);
        loop {
            if let Err(error) = marker_link::scan_between_connects(&mut scanner, &radio).await {
                log::error!("[dongle] scan refused: {error:?}");
            }
        }
    };
    let expire = async {
        loop {
            Timer::after_millis(400).await;
            if let Some(error) = pairing(|pairing| pairing.expire(Instant::now())) {
                log::error!("[dongle] pairing ended: {error:?}");
            }
        }
    };
    let relay = async {
        loop {
            let bonded = slot.0.get().map(|bond| bond.bd_addr);
            let Some(tracker) = pairing(|pairing| pairing.target(bonded)) else {
                RESTART.wait().await;
                continue;
            };
            session(&stack, &radio, tracker, &slot).await;
            Timer::after(RETRY_PAUSE).await;
        }
    };
    let tasks = join4(scan, expire, relay, person(&stack, &slot));
    match select(runner.run_with_handler(&Reports), tasks).await {
        Either::First(result) => log::error!("[dongle] FAIL: Bluetooth stopped: {result:?}"),
        Either::Second((never, ..)) => never,
    }
}

async fn person(stack: &DongleStack<'_>, slot: &Slot) {
    for step in STEPS.iter().filter(|step| step.on_dongle) {
        let start = Instant::from_secs(step.secs) - LEAD;
        if step.forgets == Some(Side::Dongle) {
            Timer::at(start - LEAD).await;
            forget(stack, slot);
        }
        Timer::at(start).await;
        pairing(|pairing| pairing.open(Instant::now() + PAIRING_WINDOW));
        RESTART.signal(());
        log::info!("[dongle] {}", step.name);
    }

    Timer::at(Instant::from_secs(SHARED_KEY_SECS) - LEAD).await;
    forget(stack, slot);
    Timer::at(Instant::from_secs(SHARED_KEY_SECS)).await;
    let bond = shared_key(ble_address(TRACKER_SERIAL));
    if let Err(error) = stack.add_bond_information(marker_link::bond_information(&bond)) {
        log::error!("[dongle] FAIL: key not taken: {error:?}");
    }
    slot.0.set(Some(bond));
    RESTART.signal(());
    log::info!("[dongle] a key from USB");
}

fn forget(stack: &DongleStack<'_>, slot: &Slot) {
    if let Some(bond) = slot.0.take() {
        let _ = stack.remove_bond_information(marker_link::bond_information(&bond).identity);
    }
}

/// Connects to `tracker`, pairs with it or uses the stored key, and keeps the link until it drops.
async fn session(
    stack: &DongleStack<'_>,
    radio: &Radio<NoopRawMutex>,
    tracker: [u8; 6],
    slot: &Slot,
) {
    let config = ConnectConfig {
        connect_params: marker_link::tracker_params(),
        scan_config: ScanConfig {
            filter_accept_list: &[Address::random(tracker)],
            ..Default::default()
        },
    };
    let urgent = pairing(|pairing| pairing.tracker() == Some(tracker));
    let turn = radio.turn(urgent).await;
    let connected = with_timeout(CONNECT_TIMEOUT, stack.central().connect(&config)).await;
    drop(turn);
    let conn = match connected {
        Ok(Ok(conn)) => conn,
        failed => {
            log::warn!(
                "[dongle] not connected: {:?}",
                failed.map(|result| result.map(|_| ()))
            );
            return;
        }
    };
    if let Err(problem) = relay(stack, &conn, tracker, slot).await {
        log::warn!("[dongle] {problem}");
    }
    conn.disconnect();
}

async fn relay(
    stack: &DongleStack<'_>,
    conn: &Connection<'_, DefaultPacketPool>,
    tracker: [u8; 6],
    slot: &Slot,
) -> Result<(), String> {
    let has_bond = slot.0.get().is_some();
    let _ = conn.set_bondable(true);
    let (_, bond) = marker_link::encrypt(conn, SECURITY_TIMEOUT)
        .await
        .map_err(|error| format!("not secured: {error:?}"))?;
    if bond.is_none() && !has_bond {
        return Err("paired without a bond".into());
    }
    let paired = pairing(|pairing| pairing.secured(tracker));
    if let Some(bond) = &bond {
        slot.0.set(Some(marker_link::bond_entry(bond)));
    }
    if paired && pairing(|pairing| pairing.saved(tracker)) {
        log::info!("[dongle] paired");
    }

    let _ = conn.set_phy(stack, PhyKind::Le2M).await;
    let _ = conn
        .update_data_length(stack, LINK_PAYLOAD, LINK_PAYLOAD_MICROS)
        .await;
    let config = L2capChannelConfig {
        mtu: Some(SDU),
        mps: Some(LINK_PAYLOAD - 4),
        flow_policy: CreditFlowPolicy::Every(4),
        initial_credits: Some(16),
    };
    let open = async |psm| {
        with_timeout(
            CONNECT_TIMEOUT,
            L2capChannel::create(stack, conn, psm, &config),
        )
        .await
        .map_err(|_| format!("channel {psm:#x} timed out"))?
        .map_err(|error| format!("channel {psm:#x} refused: {error:?}"))
    };
    let (_control_out, mut control) = open(PSM_CONTROL).await?.split();
    let (_data_out, mut data) = open(PSM_DATA).await?.split();
    log::info!("[dongle] tracker connected");

    let gone = async {
        loop {
            match conn.next().await {
                ConnectionEvent::Disconnected { reason } => {
                    return format!("tracker gone: {reason:?}");
                }
                ConnectionEvent::PhyUpdated { .. } => {
                    if let Err(error) = marker_link::shorten_interval(stack, conn).await {
                        log::info!("[dongle] keeps the first interval: {error:?}");
                    }
                }
                ConnectionEvent::ConnectionRateChanged { conn_interval, .. } => {
                    log::info!("[dongle] interval of {} us", conn_interval.as_micros());
                }
                _ => {}
            }
        }
    };
    let (mut control_buffer, mut data_buffer) = ([0; SDU as usize], [0; SDU as usize]);
    let end = select3(
        gone,
        async { while control.receive(stack, &mut control_buffer).await.is_ok() {} },
        async { while data.receive(stack, &mut data_buffer).await.is_ok() {} },
    )
    .await;
    match end {
        embassy_futures::select::Either3::First(problem) => Err(problem),
        _ => Err("a channel closed".into()),
    }
}
