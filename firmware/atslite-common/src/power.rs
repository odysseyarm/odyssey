//! NPM1300 power management: charging, ship mode and power-off.

use embassy_futures::select::select;
use embassy_nrf::pac;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, with_timeout};
use npm1300_rs::charger::DischargeCurrentLimit;
use npm1300_rs::mainreg::Vbusin1EventMask;
use npm1300_rs::sysreg::VbusInCurrentLimit;
use tracker_link::start::{Boot, Start};

use crate::pmic_leds::{BatteryLevel, LedState, PmicLedsHandle};

/// Raised when VBUS goes away.
static VBUS_REMOVED_SIG: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// GPREGRET value that says that the unit was turned off, for the start after the reset.
const GPREGRET_PENDING_SHIP: u8 = 0x42;

pub const CHARGE_CURRENT_MA: u16 = 310;

pub const DISCHARGE_CURRENT: DischargeCurrentLimit = DischargeCurrentLimit::Low;

pub fn notify_vbus_removed() {
    VBUS_REMOVED_SIG.signal(());
}

/// Keeps the unit off after the next reset, see [`start`]. GPREGRET survives it.
pub fn set_pending_ship_flag() {
    let p = pac::POWER;
    p.gpregret(0)
        .write(|w| w.set_gpregret(GPREGRET_PENDING_SHIP));
}

/// Reads and clears what [`set_pending_ship_flag`] left.
fn take_pending_ship_flag() -> bool {
    let p = pac::POWER;
    let v = p.gpregret(0).read().gpregret();
    p.gpregret(0).write(|w| w.set_gpregret(0));
    v == GPREGRET_PENDING_SHIP
}

/// Powers off into PMIC ship mode. Returns only if VBUS is present.
pub async fn power_off_unplugged<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    let mut pmic = pmic.lock().await;
    if pmic.get_vbus_in_status().await?.is_vbus_in_present {
        return Ok(());
    }
    defmt::trace!("Enter ship mode");
    pmic.enter_ship_mode().await?;
    loop {
        cortex_m::asm::wfe();
    }
}

/// Powers off after a long press. Without VBUS the PMIC enters ship mode. With VBUS present
/// it resets and stays off, see [`start`].
pub async fn handle_long_press_power_off<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
) -> Result<core::convert::Infallible, npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    use cortex_m::peripheral::SCB;

    power_off_unplugged(pmic).await?;

    set_pending_ship_flag();

    defmt::trace!("Resetting to stay off with VBUS present");

    SCB::sys_reset();
}

/// Finds out why the unit started, and keeps it off until the button is pressed if somebody turned
/// it off. Call [`turn_on`] with the result once USB is up.
pub async fn start<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &PmicLedsHandle,
    pwr_btn: &mut embassy_nrf::gpio::Input<'_, embassy_nrf::mode::Async>,
) -> Result<Start, npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    use embassy_nrf::reset::ResetReason;
    let reasons = embassy_nrf::reset::read_reasons();
    embassy_nrf::reset::clear_reasons();
    let usb_power = pmic
        .lock()
        .await
        .get_vbus_in_status()
        .await?
        .is_vbus_in_present;
    let start = Start::new(Boot {
        turned_off: take_pending_ship_flag(),
        reset_pin: reasons.contains(ResetReason::RESETPIN),
        woken_by_usb: reasons.contains(ResetReason::VBUS),
        powered_up: reasons.is_empty(),
        usb_power,
    });
    defmt::info!(
        "{:?}, reset reasons {:?}, VBUS {}",
        defmt::Debug2Format(&start),
        defmt::Debug2Format(&reasons),
        usb_power
    );
    if start == Start::StaysOff {
        stay_off(pmic, leds, pwr_btn, core::future::pending()).await;
    }
    if start != Start::ForComputer {
        leds.set_state(LedState::TurningOn);
    }
    Ok(start)
}

/// Turns the unit on for good. If only the cable started it, it stays off until `computer` ends or
/// the button is pressed.
pub async fn turn_on<I2c, Delay>(
    start: Start,
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &PmicLedsHandle,
    pwr_btn: &mut embassy_nrf::gpio::Input<'_, embassy_nrf::mode::Async>,
    computer: impl Future<Output = ()>,
) where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    if start == Start::ForComputer {
        stay_off(pmic, leds, pwr_btn, computer).await;
        leds.set_state(LedState::TurningOn);
    }
}

/// How often a unit that is off looks at the charger.
const OFF_POLL: Duration = Duration::from_millis(500);

/// Keeps the unit off until the button is pressed or `computer` ends. The light shows how the
/// battery charges. Enters ship mode once the cable is out.
async fn stay_off<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &PmicLedsHandle,
    pwr_btn: &mut embassy_nrf::gpio::Input<'_, embassy_nrf::mode::Async>,
    computer: impl Future<Output = ()>,
) where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    let charge = async {
        loop {
            let charged = async {
                power_off_unplugged(pmic).await?;
                pmic.lock().await.get_charger_status().await
            };
            match charged.await {
                Ok(status) => leds.set_state_seamless(LedState::Battery {
                    level: BatteryLevel::new(true, status.is_charging_complete, 0.0),
                    ble_connected: false,
                }),
                // The next look tries again.
                Err(error) => {
                    defmt::error!("PMIC read failed: {:?}", defmt::Debug2Format(&error));
                }
            }
            let _ = with_timeout(OFF_POLL, VBUS_REMOVED_SIG.wait()).await;
        }
    };
    let on = select(crate::power_button::wait_for_full_press(pwr_btn), computer);
    select(charge, on).await;
}

pub async fn pmic_setup<I2c, Delay>(
    pmic: &mut npm1300_rs::NPM1300<I2c, Delay>,
) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    use npm1300_rs::Shphldtim;
    use npm1300_rs::gpios::{GpioConfigBuilder, GpioMode};
    use npm1300_rs::mainreg::Vbusin0EventMask;

    pmic.set_ship_hold_press_timer(Shphldtim::Ms304).await?;
    pmic.use_ship_hold_button_only().await?;
    pmic.configure_gpio(
        0,
        GpioConfigBuilder::default().mode(GpioMode::GpoIrq).build(),
    )
    .await?;
    pmic.enable_vbusin0_interrupts(Vbusin0EventMask::VBUS_REMOVED)
        .await?;
    pmic.enable_vbusin1_interrupts(
        Vbusin1EventMask::CC1_STATE_CHANGE | Vbusin1EventMask::CC2_STATE_CHANGE,
    )
    .await?;

    Ok(())
}

/// Configures and starts battery charging.
pub async fn configure_and_start_charging<I2c, Delay>(
    pmic: &mut npm1300_rs::NPM1300<I2c, Delay>,
    vbus_limit: VbusInCurrentLimit,
) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    pmic.set_charger_current(CHARGE_CURRENT_MA).await?;
    pmic.clear_charger_errors().await?;
    pmic.set_vbus_in_current_limit(vbus_limit).await?;
    pmic.set_discharge_current_limit(DISCHARGE_CURRENT).await?;
    pmic.set_normal_temperature_termination_voltage(
        npm1300_rs::charger::ChargerTerminationVoltage::V4_15,
    )
    .await?;
    pmic.set_warm_temperature_termination_voltage(
        npm1300_rs::charger::ChargerTerminationVoltage::V4_00,
    )
    .await?;
    pmic.use_ntc_measurements().await?;
    pmic.enable_battery_recharge().await?;
    pmic.enable_battery_charging().await
}
