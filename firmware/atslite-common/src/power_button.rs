//! Power button: a full press powers the device off, or wakes it from faux-off.

use embassy_nrf::gpio::Input;
use embassy_nrf::mode::Async;
use embassy_time::{Duration, Timer, with_timeout};

/// The PMIC wakes the unit from ship mode after the same hold (`Shphldtim::Ms304` in
/// [`crate::power::pmic_setup`]), so the button feels the same with and without USB.
const FULL_PRESS: Duration = Duration::from_millis(304);

/// Powers off after a full press, once the button is released. If the PMIC fails then, the unit
/// stays on and the next press tries again.
///
/// The press that woke the unit can still be held when this starts. It is ignored until its
/// release, or a long wake press would switch the unit straight back off.
pub async fn power_button_loop<I2c, Delay>(
    mut btn: Input<'_, Async>,
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &crate::pmic_leds::PmicLedsHandle,
) -> !
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    btn.wait_for_high().await;
    loop {
        wait_for_full_press(&mut btn).await;
        defmt::info!("Full press detected - powering off");
        let _hold = leds.hold(crate::pmic_leds::LedState::TurningOff).await;
        // Let the user see the turning-off animation.
        Timer::after_millis(1000).await;
        // Power off only after release.
        btn.wait_for_high().await;
        let Err(error) = crate::power::handle_long_press_power_off(pmic).await;
        defmt::error!("Power-off failed: {:?}", defmt::Debug2Format(&error));
    }
}

/// Returns once the button has been held for [`FULL_PRESS`] without a break. Contact bounce
/// restarts the hold.
pub async fn wait_for_full_press(btn: &mut Input<'_, Async>) {
    loop {
        btn.wait_for_low().await;
        if with_timeout(FULL_PRESS, btn.wait_for_high()).await.is_err() {
            return;
        }
    }
}
