//! NPM1300 power management: charging, ship mode and power-off.

use embassy_nrf::pac;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use npm1300_rs::charger::DischargeCurrentLimit;
use npm1300_rs::mainreg::Vbusin1EventMask;
use npm1300_rs::sysreg::VbusInCurrentLimit;

use crate::pmic_leds::{BatteryLevel, LedState, PmicLedsHandle};

/// Raised when VBUS goes away.
pub static VBUS_REMOVED_SIG: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// GPREGRET value that marks a ship-mode entry pending across a reset.
const GPREGRET_PENDING_SHIP: u8 = 0x42;

pub const CHARGE_CURRENT_MA: u16 = 310;

pub const DISCHARGE_CURRENT: DischargeCurrentLimit = DischargeCurrentLimit::Low;

/// The light of a unit that is off but has VBUS.
const OFF_WHILE_CHARGING: LedState = LedState::Battery {
    level: BatteryLevel::Charging,
    ble_connected: false,
};

pub fn notify_vbus_removed() {
    VBUS_REMOVED_SIG.signal(());
}

/// Marks ship mode as pending in GPREGRET, which survives a reset.
pub fn set_pending_ship_flag() {
    let p = pac::POWER;
    p.gpregret(0)
        .write(|w| w.set_gpregret(GPREGRET_PENDING_SHIP));
}

/// Reads and clears the pending ship-mode flag.
pub fn take_pending_ship_flag() -> bool {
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
/// this sets the pending ship flag and resets into faux-off instead.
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

    defmt::trace!("System resetting into faux off due to long-press with VBUS present");

    SCB::sys_reset();
}

/// Marks ship mode as pending if VBUS instead of the power button started the unit, so that
/// [`handle_pending_ship`] keeps it off while it charges.
pub async fn handle_boot_vbus_policy<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &PmicLedsHandle,
) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    use embassy_nrf::reset::ResetReason;
    let rr = embassy_nrf::reset::read_reasons();
    embassy_nrf::reset::clear_reasons();
    defmt::trace!("Reset reasons: {:?}", defmt::Debug2Format(&rr));

    let vbus_present = pmic
        .lock()
        .await
        .get_vbus_in_status()
        .await?
        .is_vbus_in_present;
    let woke_by_gpio = rr.contains(ResetReason::RESETPIN);
    let woke_by_vbus = rr.contains(ResetReason::VBUS);

    if woke_by_gpio {
        defmt::trace!("Booted via GPIO");
        return Ok(());
    }

    if woke_by_vbus || (rr.is_empty() && vbus_present) {
        if vbus_present {
            leds.set_state(OFF_WHILE_CHARGING).await;
        } else {
            leds.set_state(LedState::Off).await;
        }
        set_pending_ship_flag();
    }
    Ok(())
}

/// Finishes a power-off from before the reset, if one is pending: enters ship mode, and with VBUS
/// present waits for its removal first. Returns if none is pending or the button turns the unit on.
pub async fn handle_pending_ship<I2c, Delay>(
    pmic: &embassy_sync::mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        npm1300_rs::NPM1300<I2c, Delay>,
    >,
    leds: &PmicLedsHandle,
    pwr_btn: &mut embassy_nrf::gpio::Input<'_, embassy_nrf::mode::Async>,
) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    if !take_pending_ship_flag() {
        return Ok(());
    }
    let vbus_present = pmic
        .lock()
        .await
        .get_vbus_in_status()
        .await?
        .is_vbus_in_present;
    if !vbus_present {
        defmt::trace!("Pending ship with no VBUS -> ship now");
        leds.set_state(LedState::Off).await;
        pmic.lock().await.enter_ship_mode().await?;
        loop {
            cortex_m::asm::wfe();
        }
    }
    defmt::trace!("Pending ship but VBUS present -> wait for removal");
    // The charging light stays on while the unit is off with VBUS present.
    leds.set_state(OFF_WHILE_CHARGING).await;
    embassy_futures::select::select(
        async {
            VBUS_REMOVED_SIG.wait().await;
            pmic.lock().await.enter_ship_mode().await.unwrap();
            loop {}
        },
        crate::power_button::wait_for_full_press(pwr_btn),
    )
    .await;
    Ok(())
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
