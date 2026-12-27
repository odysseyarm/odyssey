//! Hardware side of the Bluetooth build: marker outputs, status LED, button and serial number.
//! `marker_control_board::link` holds the BLE peripheral itself.

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use embassy_futures::select::select;
use embassy_nrf::gpio::Input;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_time::{Instant, Timer};
use embedded_storage_async::nor_flash::NorFlash;
pub(crate) use marker_control_board::link::CHANGED;
use marker_control_board::link::{self, OTA_ACTIVE, OTA_TRIAL, state};
use marker_control_board::{ButtonAction, Led, PowerButton};
use nrf_sdc::mpsl;
use odyssey_protocol::marker_control::OutputState;
use trouble_host::prelude::Controller;

use crate::hardware::{Markers, reset_safe};

/// Colour the button task forces over the normal status: the clear warning and confirmation.
static LED_OVERRIDE: Mutex<CriticalSectionRawMutex, RefCell<Option<Led>>> =
    Mutex::new(RefCell::new(None));
/// Confirmation flashes after a clear.
const CLEAR_FLASHES: u32 = 4;
const CLEAR_FLASH_MS: u64 = 150;

fn set_led_override(led: Option<Led>) {
    let changed = LED_OVERRIDE.lock(|cell| cell.replace(led) != led);
    if changed {
        CHANGED.signal(());
    }
}

/// Hardware uuid from FICR DEVICEID, least significant byte first.
fn device_serial() -> [u8; 6] {
    let low = embassy_nrf::pac::FICR.deviceid(0).read().to_le_bytes();
    let high = embassy_nrf::pac::FICR.deviceid(1).read().to_le_bytes();
    [low[0], low[1], low[2], low[3], high[0], high[1]]
}

/// Runs the BLE peripheral and resets the board if it stops.
pub(crate) async fn run<C: Controller, F: NorFlash>(
    controller: C,
    flash: F,
    ota_flash: &AsyncMutex<NoopRawMutex, mpsl::Flash<'_>>,
    seed: [u8; 32],
) {
    ble_crypto::init(seed);
    if let Ok(table) = link::Table::new() {
        link::run(controller, &table, flash, ota_flash, device_serial()).await;
    }
    reset_safe();
}

pub(crate) async fn outputs(mut markers: Markers<'_>) {
    let mut previous = false;
    let mut previous_led = Led::Off;
    loop {
        let now = Instant::now().as_millis();
        let pairing = link::enrollment_active();
        let inhibited = crate::DFU_PENDING.load(Ordering::Acquire)
            || OTA_ACTIVE.load(Ordering::Acquire)
            || OTA_TRIAL.load(Ordering::Acquire);
        let (on, lease, (led, edge)) = state(|s| {
            (
                s.on() && !inhibited,
                s.deadline(),
                if inhibited {
                    Led::White.blink(now)
                } else {
                    LED_OVERRIDE
                        .lock(|cell| *cell.borrow())
                        .map(|led| (led, None))
                        .unwrap_or_else(|| Led::status(s, pairing, now))
                },
            )
        });
        if on != previous {
            if markers.set(on).is_err() {
                reset_safe();
            }
            previous = on;
        }
        // A failed LED write only loses the indicator; it must not reset the outputs.
        if led != previous_led && markers.set_led(led.bits()).is_ok() {
            previous_led = led;
        }
        let deadline = [lease, link::enrollment_deadline(now), edge]
            .into_iter()
            .flatten()
            .min();
        let expiry = async {
            match deadline {
                Some(deadline) => Timer::at(Instant::from_millis(deadline)).await,
                None => core::future::pending::<()>().await,
            }
        };
        select(CHANGED.wait(), expiry).await;
    }
}

pub(crate) async fn button(button: Input<'_>) {
    let mut clicks = PowerButton::default();
    loop {
        let low = button.is_low();
        Timer::after_millis(30).await;
        if low != button.is_low() {
            continue;
        }
        match clicks.observe(low, Instant::now().as_millis()) {
            Some(ButtonAction::Click) => {
                state(OutputState::click);
                CHANGED.signal(());
            }
            Some(ButtonAction::Enroll) => link::open_enrollment(),
            Some(ButtonAction::Clear) => {
                link::clear_bonds().await;
                for _ in 0..CLEAR_FLASHES {
                    set_led_override(Some(Led::White));
                    Timer::after_millis(CLEAR_FLASH_MS).await;
                    set_led_override(Some(Led::Off));
                    Timer::after_millis(CLEAR_FLASH_MS).await;
                }
                set_led_override(None);
                link::open_enrollment();
            }
            None => {}
        }
        // Red warns while the hold is past enrollment and still short of the clear.
        if clicks.clear_pending() {
            set_led_override(Some(Led::Red));
        } else if LED_OVERRIDE.lock(|cell| *cell.borrow()) == Some(Led::Red) {
            set_led_override(None);
        }
    }
}
