//! Battery monitoring: samples the NPM1300 every 500 ms, runs the nRF fuel gauge, publishes
//! the state of charge, VBUS and charge state, and sets the status LED from them. Powers off
//! when the battery is empty or nobody uses the unit.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use backon::{ConstantBuilder, EmbassySleeper, Retryable};
use embassy_nrf::mode::Async;
use embassy_nrf::twim::Twim;
use embassy_time::{Delay, Duration, Ticker, Timer};
use npm1300_rs::NPM1300;
use nrf_fuel_gauge as fg;
pub use tracker_link::unused::measured as measured_turning;
use tracker_link::unused::{LastUse, Uses};

use crate::pmic_leds::{BatteryLevel, LedState, PMIC_LEDS, PmicLedsHandle};
use crate::power;

pub static SOC_PERCENT: AtomicU8 = AtomicU8::new(0);
pub static VBUS_PRESENT: AtomicBool = AtomicBool::new(false);
pub static CHARGE_COMPLETE: AtomicBool = AtomicBool::new(false);

/// Re-derives the LED state from the last battery reading and the BLE connection. Call it when
/// the BLE connection changes so the LED reacts without waiting for the next battery tick.
pub fn update_led_for_ble_state() {
    let vbus_present = VBUS_PRESENT.load(Ordering::Relaxed);
    let soc = SOC_PERCENT.load(Ordering::Relaxed) as f32;
    let charged = CHARGE_COMPLETE.load(Ordering::Relaxed);
    let state = led_state(vbus_present, charged, soc);
    PMIC_LEDS.set_state_seamless(state);
}

fn led_state(vbus_present: bool, charged: bool, soc: f32) -> LedState {
    LedState::Battery {
        level: BatteryLevel::new(vbus_present, charged, soc),
        ble_connected: crate::ble::peripheral::is_connected(),
    }
}

/// Returns the seconds from `last_us` to `now_us`. A failed or skipped sample must not advance
/// the caller's `last_us`, so `dt` keeps covering it.
fn elapsed_secs(last_us: u64, now_us: u64) -> f32 {
    now_us.saturating_sub(last_us) as f32 / 1_000_000.0
}

/// The LP852040 cell is rated down to 3.0 V. The margin covers ADC error.
const EMPTY_BATTERY_VOLTS: f32 = 3.1;

/// A load dip is shorter than this.
const EMPTY_BATTERY_US: u64 = 5_000_000;

/// Returns when the battery became low without USB, or `None` if it is not low. `since_us` is
/// the result for the previous sample.
fn low_since(since_us: Option<u64>, now_us: u64, volts: f32, vbus_present: bool) -> Option<u64> {
    (volts < EMPTY_BATTERY_VOLTS && !vbus_present).then_some(since_us.unwrap_or(now_us))
}

#[cfg(test)]
mod tests {
    use super::{EMPTY_BATTERY_US, elapsed_secs, low_since};

    #[test]
    fn only_a_battery_that_stays_low_without_usb_is_empty() {
        let start = 7_000_000;
        let end = start + EMPTY_BATTERY_US;
        let first = low_since(None, start, 3.05, false);
        assert_eq!(first, Some(start));
        assert_eq!(low_since(first, end, 3.05, false), Some(start));
        assert_eq!(low_since(first, end, 3.1, false), None);
        assert_eq!(low_since(first, end, 3.05, true), None);
        assert_eq!(low_since(None, end, 3.05, false), Some(end));
    }

    #[test]
    fn skipped_samples_accumulate_until_success_resets_clock() {
        let mut last_us = 500_000;
        // Ticks at 1.0 s and 1.5 s were skipped; the next success covers 1.5 s.
        assert_eq!(elapsed_secs(last_us, 2_000_000), 1.5);
        last_us = 2_000_000;
        assert_eq!(elapsed_secs(last_us, 2_500_000), 0.5);
    }
}

#[embassy_executor::task]
pub async fn power_state_task(
    pmic: &'static embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        NPM1300<Twim<'static, Async>, Delay>,
    >,
    leds: &'static PmicLedsHandle,
    battery_model: &'static nrfxlib_sys::battery_model,
) -> ! {
    use embassy_time::Instant;

    // The ADC reports an invalid battery voltage until its first conversion completes.
    // `None` means the read itself failed (already logged); no measurement exists.
    struct AdcNotReady(Option<f32>);
    let (v0, t0) = (|| async {
        let mut guard = pmic.lock().await;
        let v = guard.measure_vbat().await.map_err(|error| {
            defmt::error!(
                "[fg] init vbat read failed: {:?}",
                defmt::Debug2Format(&error)
            );
            AdcNotReady(None)
        })?;
        if v > 2.5 {
            let t = guard.measure_die_temperature().await.map_err(|error| {
                defmt::error!(
                    "[fg] init temperature read failed: {:?}",
                    defmt::Debug2Format(&error)
                );
                AdcNotReady(None)
            })?;
            Ok((v, t))
        } else {
            Err(AdcNotReady(Some(v)))
        }
    })
    .retry(
        ConstantBuilder::default()
            .with_delay(core::time::Duration::from_millis(50))
            .without_max_times(),
    )
    .sleep(EmbassySleeper)
    .notify(|e: &AdcNotReady, _| match e.0 {
        Some(v) => defmt::trace!("[fg] vbat={} V invalid, waiting for ADC...", v),
        None => defmt::trace!("[fg] init PMIC read failed, retrying..."),
    })
    .await
    .unwrap_or_else(|_| defmt::unreachable!("unbounded retry gave up during init"));

    defmt::trace!("[fg] init: v0={} V, t0={} °C", v0, t0);

    let init = fg::Initial { v0, i0: 0.0, t0 };
    let cfg = fg::default_config().unwrap();
    let mut gauge = fg::FuelGauge::init(battery_model, init, Some(&cfg)).unwrap();

    let mut tick = Ticker::every(Duration::from_millis(500));
    let mut last_us = Instant::now().as_micros();

    let mut battery_low_since = None;
    let mut last_use = LastUse::new(Instant::now());
    (|| async {
        pmic.lock()
            .await
            .configure_auto_ibat_measurement(true)
            .await
            .inspect_err(|error| {
                defmt::error!(
                    "[fg] auto ibat config failed: {:?}",
                    defmt::Debug2Format(error)
                );
            })
    })
    .retry(
        ConstantBuilder::default()
            .with_delay(core::time::Duration::from_millis(50))
            .without_max_times(),
    )
    .sleep(EmbassySleeper)
    .await
    .unwrap_or_else(|_| defmt::unreachable!("unbounded retry gave up configuring ibat"));

    loop {
        tick.next().await;
        let now = Instant::now();
        let dt = elapsed_secs(last_us, now.as_micros());
        // A failed read below leaves this empty, so it ends the run of low samples.
        let low_before = battery_low_since.take();

        let (v, i, t) = {
            let mut pm = pmic.lock().await;
            let v = match pm.measure_vbat().await {
                Ok(v) => v,
                Err(error) => {
                    defmt::error!("[fg] vbat read failed: {:?}", defmt::Debug2Format(&error));
                    continue;
                }
            };
            let i = match pm
                .calculate_ibat(power::DISCHARGE_CURRENT, power::CHARGE_CURRENT_MA)
                .await
            {
                Ok(scale) => scale,
                Err(_) => {
                    defmt::error!("Failed to get full scale current from PMIC");
                    continue;
                }
            };
            let t = match pm.measure_die_temperature().await {
                Ok(t) => t,
                Err(error) => {
                    defmt::error!(
                        "[fg] temperature read failed: {:?}",
                        defmt::Debug2Format(&error)
                    );
                    continue;
                }
            };
            defmt::trace!("[fg] v={} V  ibat={} µA  t={} °C  dt={} s", v, i, t, dt);
            (v, i as f32 / 1_000_000.0, t)
        };

        let vbus_present = {
            let mut pm = pmic.lock().await;
            match pm.get_vbus_in_status().await {
                Ok(s) => s.is_vbus_in_present,
                Err(error) => {
                    defmt::error!("[fg] VBUS read failed: {:?}", defmt::Debug2Format(&error));
                    continue;
                }
            }
        };

        battery_low_since = low_since(low_before, now.as_micros(), v, vbus_present);
        let empty =
            battery_low_since.is_some_and(|since| now.as_micros() - since >= EMPTY_BATTERY_US);
        let unused = last_use.may_turn_off(now, Uses::look(vbus_present));
        if empty || unused {
            defmt::warn!("Powering off: empty={} ({} V) unused={}", empty, v, unused);
            let _hold = leds.hold(LedState::TurningOff);
            Timer::after_millis(1000).await;
            match power::power_off_unplugged(pmic).await {
                Ok(()) => defmt::info!("USB connected - staying on"),
                Err(error) => {
                    defmt::error!("Power-off failed: {:?}", defmt::Debug2Format(&error));
                }
            }
        }

        // A failed read leaves the light on plain charging; the fuel gauge sample is still valid.
        let charged = match pmic.lock().await.get_charger_status().await {
            Ok(status) => status.is_charging_complete,
            Err(error) => {
                defmt::error!(
                    "[fg] charger status read failed: {:?}",
                    defmt::Debug2Format(&error)
                );
                false
            }
        };

        let soc = match gauge.update(v, i, t, dt, vbus_present) {
            Ok(soc) => soc,
            Err(error) => {
                defmt::error!("[fg] update failed: {:?}", defmt::Debug2Format(&error));
                continue;
            }
        };
        // Only a processed sample consumes the interval; skipped ticks accumulate into the next dt.
        last_us = now.as_micros();

        SOC_PERCENT.store(soc as u8, Ordering::Relaxed);
        VBUS_PRESENT.store(vbus_present, Ordering::Relaxed);
        CHARGE_COMPLETE.store(charged, Ordering::Relaxed);

        defmt::trace!("[fg] soc={} %  vbus={}", soc, vbus_present);

        leds.set_state_seamless(led_state(vbus_present, charged, soc));
    }
}
