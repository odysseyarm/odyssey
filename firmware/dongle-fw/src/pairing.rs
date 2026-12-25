//! Pairing mode: the session the host opened, the pairing LED, and the result sent to the host.
//! The rules are in [`dongle_link::Pairing`].

use core::cell::RefCell;

use dongle_link::Pairing;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use odyssey_protocol::v1::{BondedDevice, DongleToHost, MAX_DEVICES, PairingError, PairingResult};

use crate::ble::central::{RESTART_CENTRAL, Uuid};

static PAIRING: Mutex<CriticalSectionRawMutex, RefCell<Pairing>> =
    Mutex::new(RefCell::new(Pairing::new()));

fn with<R>(f: impl FnOnce(&mut Pairing) -> R) -> R {
    PAIRING.lock(|pairing| f(&mut pairing.borrow_mut()))
}

pub(crate) fn is_searching() -> bool {
    with(|pairing| pairing.is_searching())
}

/// Whether `tracker` was found and is about to be paired.
pub(crate) fn is_connecting(tracker: Uuid) -> bool {
    with(|pairing| pairing.tracker() == Some(tracker))
}

pub(crate) fn open(timeout: Duration) {
    with(|pairing| pairing.open(Instant::now() + timeout));
    // Drops the tracker of a pairing that this one replaces.
    RESTART_CENTRAL.signal(());
}

/// Picks `tracker` if a search is waiting for one, and has the central connect to it.
pub(crate) fn found(tracker: Uuid) -> bool {
    let found = with(|pairing| pairing.found(tracker));
    if found {
        RESTART_CENTRAL.signal(());
    }
    found
}

/// Adds the tracker being paired to `targets`, which holds the bonded ones.
pub(crate) async fn add_target(targets: &mut heapless::Vec<Uuid, MAX_DEVICES>) {
    if let Err(error) = with(|pairing| pairing.add_target(targets)) {
        report(Err(error)).await;
    }
}

/// Returns whether `tracker`, whose link is now encrypted, is the one being paired. If so, its
/// pairing has to end with [`saved`].
pub(crate) fn secured(tracker: Uuid) -> bool {
    with(|pairing| pairing.secured(tracker))
}

/// Ends the pairing of `tracker` with `result`.
pub(crate) async fn saved(tracker: Uuid, result: Result<BondedDevice, PairingError>) {
    if with(|pairing| pairing.saved(tracker)) {
        report(result).await;
    }
}

/// Ends an open pairing and tells the host. Leaves one alone whose bond is being saved.
pub(crate) async fn cancel() {
    if let Some(error) = with(Pairing::cancel) {
        abandon(error).await;
    }
}

async fn abandon(error: PairingError) {
    // Stops the task of the tracker that was being paired.
    RESTART_CENTRAL.signal(());
    report(Err(error)).await;
}

/// Sends the result on bulk IN with the other unsolicited messages. EP0 carries only
/// responses, so the host never polls it for events.
async fn report(result: Result<BondedDevice, PairingError>) {
    let message = DongleToHost::PairingResult(PairingResult { result });
    // The host waits for this one, so it gets a place in a full queue unless nobody reads it.
    if with_timeout(Duration::from_secs(5), crate::HOST_RESPONSES.send(message))
        .await
        .is_err()
    {
        defmt::warn!("HOST_RESPONSES full, dropped the pairing result");
    }
}

/// Blinks the pairing LED while a pairing is open and ends it at its deadline.
#[embassy_executor::task]
pub async fn pairing_led_task(mut blue: embassy_nrf::gpio::Output<'static>) -> ! {
    loop {
        if with(|pairing| pairing.is_open()) {
            // The LED is active-low.
            blue.set_low();
            Timer::after(Duration::from_millis(200)).await;
            blue.set_high();
            Timer::after(Duration::from_millis(200)).await;
            if let Some(error) = with(|pairing| pairing.expire(Instant::now())) {
                abandon(error).await;
            }
        } else {
            blue.set_high();
            Timer::after(Duration::from_millis(500)).await;
        }
    }
}
