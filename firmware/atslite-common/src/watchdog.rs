//! The watchdog, which the stage2 bootloader starts.

use embassy_executor::Spawner;
use embassy_nrf::Peri;
use embassy_nrf::peripherals::WDT0;
use embassy_nrf::wdt::{Config, HaltConfig, SleepConfig, Watchdog, WatchdogHandle};
use embassy_time::Timer;

/// Feeds the running watchdog from now on.
///
/// # Panics
///
/// Panics if the bootloader started it with another configuration.
pub fn spawn_feeder(spawner: &Spawner, wdt: Peri<'static, WDT0>) {
    let mut config = Config::default();
    config.timeout_ticks = 32768 * 60; // 60 s
    config.action_during_sleep = SleepConfig::Run;
    config.action_during_debug_halt = HaltConfig::Pause;
    let (_, [handle]) = Watchdog::try_new(wdt, config).expect("Watchdog init failed");
    spawner.spawn(feeder(handle).unwrap());
}

#[embassy_executor::task]
async fn feeder(mut handle: WatchdogHandle) {
    loop {
        Timer::after_secs(30).await;
        handle.feed();
    }
}
