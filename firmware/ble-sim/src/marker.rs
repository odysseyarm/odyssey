//! The board: `link` with stand-ins for what `marker-control-board/src/main.rs` supplies, which
//! are flash, a button, the outputs and the bootloader.

use std::convert::Infallible;
use std::sync::atomic::Ordering;

use bt_hci::ControllerToHostPacket;
use bt_hci::cmd::controller_baseband::Reset;
use bt_hci::transport::Transport;
use embassy_futures::select::{Either3, Either4, select, select3, select4};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use marker_control_board::link::{
    self, CHANGED, OTA_ACTIVE, OTA_COMMIT_REQUEST, OTA_COMMIT_RESULT, OTA_CONFIRM_REQUEST,
    OTA_CONFIRMED, OTA_RESET_REQUEST, OTA_TRIAL,
};
use odyssey_protocol::marker_control::OutputState;

use crate::bsim::unix::UnixTransport;
use crate::flash::RamFlash;
use crate::{BOND_CLEAR_SECS, POWER_OFF_SECS, POWER_ON_SECS, REENROLL_SECS, controller};

/// The owner-bond partition is two 4 KiB pages.
const BOND_FLASH: usize = 8192;
/// The whole nRF52833, because `link` addresses the update partition from the chip's start.
const CHIP_FLASH: usize = 512 * 1024;
/// The button task's four white flashes between clearing the bond and opening enrollment.
const CLEAR_FLASHES: Duration = Duration::from_millis(1200);

/// Why a boot ended.
enum End {
    PowerCut,
    /// The board reset into an update it has yet to confirm.
    Update,
}

pub(crate) async fn run(transport: &UnixTransport, serial: [u8; 6]) {
    // Fixed seeds keep runs repeatable; the radio and the clock are simulated too.
    ble_crypto::init([1; 32]);
    let mut bonds = RamFlash::erased(BOND_FLASH);
    let chip = Mutex::<NoopRawMutex, _>::new(RamFlash::erased(CHIP_FLASH));
    let table = match link::Table::new() {
        Ok(table) => table,
        Err(fatal) => {
            log::error!("[marker] stopped: {fatal:?}");
            return;
        }
    };
    link::open_enrollment();
    log::info!("[marker] enrollment open");
    loop {
        let end = select4(
            link::run(controller(transport), &table, &mut bonds, &chip, serial),
            hardware(),
            button(),
            outputs(),
        )
        .await;
        match end {
            Either4::First(fatal) => {
                log::error!("[marker] stopped: {fatal:?}");
                return;
            }
            Either4::Second(End::PowerCut) => {
                log::info!("[marker] power cut");
                silence(transport).await;
            }
            Either4::Second(End::Update) => OTA_TRIAL.store(true, Ordering::Release),
        }
        // RAM starts over at boot. Flash does not.
        OTA_ACTIVE.store(false, Ordering::Release);
        link::state(|state| *state = OutputState::new());
        log::info!("[marker] booted");
    }
}

/// Takes the radio off the air until power returns: the controller is a process of its own and
/// would keep advertising without a host.
async fn silence(transport: &UnixTransport) {
    if let Err(error) = transport.write(&Reset::new()).await {
        log::error!("[marker] controller reset failed: {error}");
    }
    let discard = async {
        let mut buffer = [0; 260];
        loop {
            let _ = Transport::read::<ControllerToHostPacket<'_>>(transport, &mut buffer).await;
        }
    };
    let _: Result<(), _> =
        embassy_time::with_deadline(Instant::from_secs(POWER_ON_SECS), discard).await;
}

/// The power supply and the bootloader requests that `main.rs` answers.
async fn hardware() -> End {
    let power = async {
        if Instant::now() < Instant::from_secs(POWER_OFF_SECS) {
            Timer::at(Instant::from_secs(POWER_OFF_SECS)).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let bootloader = async {
        loop {
            match select3(
                OTA_COMMIT_REQUEST.wait(),
                OTA_CONFIRM_REQUEST.wait(),
                OTA_RESET_REQUEST.wait(),
            )
            .await
            {
                Either3::First(()) => {
                    log::info!("[marker] update marked");
                    OTA_COMMIT_RESULT.signal(true);
                }
                Either3::Second(()) => {
                    OTA_TRIAL.store(false, Ordering::Release);
                    OTA_CONFIRMED.signal(());
                    log::info!("[marker] update confirmed");
                }
                Either3::Third(()) => return,
            }
        }
    };
    match select(power, bootloader).await {
        embassy_futures::select::Either::First(()) => End::PowerCut,
        embassy_futures::select::Either::Second(()) => End::Update,
    }
}

/// Holds the button for 10 s and later for 3 s, as `main.rs` handles `ButtonAction::Clear` and
/// `ButtonAction::Enroll`.
async fn button() -> Infallible {
    Timer::at(Instant::from_secs(BOND_CLEAR_SECS)).await;
    link::clear_bonds().await;
    log::info!("[marker] bond cleared");
    Timer::after(CLEAR_FLASHES).await;
    link::open_enrollment();
    log::info!("[marker] enrollment open");
    Timer::at(Instant::from_secs(REENROLL_SECS)).await;
    link::open_enrollment();
    log::info!("[marker] enrollment open");
    std::future::pending().await
}

async fn outputs() -> Infallible {
    let mut previous = false;
    loop {
        let on = link::state(|state| state.on());
        if on != previous {
            log::info!("[marker] outputs {}", if on { "on" } else { "off" });
            previous = on;
        }
        // A demand lease lapses without a signal, so poll as well.
        let _ = with_timeout(Duration::from_millis(250), CHANGED.wait()).await;
    }
}
