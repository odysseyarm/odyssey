#![no_main]
#![no_std]
#![expect(
    unsafe_code,
    reason = "Firmware entrypoint coordinates raw channel pointers, logger state, and interrupt handoff"
)]

mod ble;
mod control;
#[cfg(not(feature = "rtt"))]
mod defmt_serial;
mod host;
mod nvmc_flash;
mod pairing;
mod storage;
mod usb;

use core::sync::atomic::{AtomicBool, Ordering};

use cortex_m_rt::{ExceptionFrame, exception};
use defmt::{info, unwrap, warn};
use embassy_executor::Spawner;
use embassy_nrf::peripherals::RNG as NRF_RNG;
#[cfg(dongle_stage)]
use embassy_nrf::wdt::{Config as WatchdogConfig, SleepConfig, Watchdog};
use embassy_nrf::{bind_interrupts, peripherals, rng, usb as nrf_usb};
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal as SyncSignal;
#[cfg(feature = "rtt")]
use {defmt_rtt as _, panic_probe as _};

// Responses to bulk requests and every unsolicited message bound for the host.
type HostResponseChannel = Channel<ThreadModeRawMutex, DongleToHost, 8>;
pub static HOST_RESPONSES: HostResponseChannel = Channel::new();

// Set while the host wants a DevicesChanged on every connect and disconnect.
pub static DEVICE_LIST_SUBSCRIBED: AtomicBool = AtomicBool::new(false);
use embassy_usb::driver::{EndpointError, EndpointIn, EndpointOut};
use nrf_sdc::{self as sdc, mpsl};
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::{BondedDevice, DONGLE_RX, DONGLE_TX, DongleToHost, PairingError};
use static_cell::StaticCell;
use trouble_host::PacketPool;
use trouble_host::prelude::DefaultPacketPool;

type Controller = nrf_sdc::SoftdeviceController<'static>;
type Pool = DefaultPacketPool;

use crate::ble::{ACTIVE_CONNECTIONS, ActiveConnections, BleManager, DevicePacketChannel};
use crate::host::Host;
use crate::storage::{BondData, Settings};

// Commands for the task that owns the host's bond database, which is preloaded
// at boot. ClearBonds sends PurgeBonds here and waits on HOST_MGMT_DONE before
// replying, so the host never keeps an LTK the dongle has forgotten.
enum HostMgmtCmd {
    PurgeBonds,
    AddBond(BondData),
}

static HOST_MGMT_CH: Channel<ThreadModeRawMutex, HostMgmtCmd, 2> = Channel::new();
static HOST_MGMT_DONE: SyncSignal<ThreadModeRawMutex, ()> = SyncSignal::new();
static HOST_MGMT_ADD_RESULT: SyncSignal<ThreadModeRawMutex, Result<(), ()>> = SyncSignal::new();
static BONDS_CLEARED: SyncSignal<ThreadModeRawMutex, ()> = SyncSignal::new();
static MPSL_STARTED: SyncSignal<ThreadModeRawMutex, ()> = SyncSignal::new();
static BLE_STARTED: SyncSignal<ThreadModeRawMutex, ()> = SyncSignal::new();
// Feeds every advertisement into the name cache and, while pairing, reports
// the first one that matches the pairing filter.
struct HostEventHandler;
impl trouble_host::prelude::EventHandler for HostEventHandler {
    fn on_adv_reports(&self, reports: trouble_host::scan::LeAdvReportsIter<'_>) {
        for r in reports {
            if let Ok(rep) = r {
                let raw = rep.addr.raw();
                let mut addr = [0u8; 6];
                addr.copy_from_slice(raw);
                let name = ble::central::extract_local_name(rep.data);
                ble::accessories::advertisement(
                    trouble_host::Address {
                        kind: rep.addr_kind,
                        addr: rep.addr,
                    },
                    rep.data,
                );
                // Cache names even outside pairing. ListBondsResponse reads them.
                if !name.is_empty() {
                    ble::central::update_device_name(addr, name.clone());
                }
                if pairing::is_active() && ble::central::adv_matches(rep.data) {
                    defmt::info!("pairing: adv/scan match {:02x}", addr);
                    ble::central::report_scan_address(addr, name);
                    break;
                }
            }
        }
    }
    fn on_ext_adv_reports(&self, reports: trouble_host::scan::LeExtAdvReportsIter<'_>) {
        for r in reports {
            if let Ok(rep) = r {
                let raw = rep.addr.raw();
                let mut addr = [0u8; 6];
                addr.copy_from_slice(raw);
                let name = ble::central::extract_local_name(rep.data);
                ble::accessories::advertisement(
                    trouble_host::Address {
                        kind: rep.addr_kind,
                        addr: rep.addr,
                    },
                    rep.data,
                );
                if !name.is_empty() {
                    ble::central::update_device_name(addr, name.clone());
                }
                if pairing::is_active() && ble::central::adv_matches(rep.data) {
                    defmt::info!("pairing: adv match (EXT) {:02x}", addr);
                    ble::central::report_scan_address(addr, name);
                    break;
                }
            }
        }
    }
}
static HOST_HANDLER: HostEventHandler = HostEventHandler;

bind_interrupts!(pub struct Irqs {
    // CLOCK_POWER is shared by USB VBUS detect and MPSL.
    CLOCK_POWER => embassy_nrf::usb::vbus_detect::InterruptHandler, mpsl::ClockInterruptHandler;

    EGU0_SWI0 => mpsl::LowPrioInterruptHandler;
    RADIO => mpsl::HighPrioInterruptHandler;
    TIMER0 => mpsl::HighPrioInterruptHandler;
    RTC0 => mpsl::HighPrioInterruptHandler;

    RNG => rng::InterruptHandler<NRF_RNG>;
    USBD => nrf_usb::InterruptHandler<peripherals::USBD>;
});

#[exception]
unsafe fn HardFault(_ef: &ExceptionFrame) -> ! {
    // A panic ends up here too. The stage stays in DFU after `CRASH_LIMIT` crashes in a row.
    let retained = embassy_nrf::pac::POWER.gpregret2();
    let crashes = better_boot::single_slot::after_crash(retained.read().gpregret());
    retained.write(|w| w.set_gpregret(crashes));
    cortex_m::peripheral::SCB::sys_reset();
}

#[embassy_executor::main]
async fn main(mut spawner: Spawner) {
    defmt::info!(
        "Booted {=str} build {=str}",
        env!("CARGO_PKG_VERSION"),
        env!("GIT_DESCRIBE")
    );
    let p = embassy_nrf::init(Default::default());
    #[cfg(dongle_stage)]
    let watchdog_config = WatchdogConfig::try_new(&p.WDT);

    // "Red" status LED on P0.08, "blue" pairing LED on P0.14. The nRF52840-DK's
    // LEDs (all white) are on P0.13-P0.16.
    let red = p.P0_08;

    let mut red = embassy_nrf::gpio::Output::new(
        red,
        embassy_nrf::gpio::Level::High,
        embassy_nrf::gpio::OutputDrive::Standard,
    );

    red.set_low();

    // Default interrupt priorities are fine.

    #[cfg(feature = "rtt")]
    let (ep_in, ep_data, ep_out) = {
        use static_cell::StaticCell;

        // With RTT the USB device carries no serial logger.
        let (builder, ep_in, ep_data, ep_out) = usb::usb_device(p.USBD);
        let usb_device = builder.build();

        static USB_DEVICE: StaticCell<embassy_usb::UsbDevice<'static, usb::UsbDriver>> =
            StaticCell::new();
        let usb = USB_DEVICE.init(usb_device);

        spawner.spawn(unwrap!(usb_device_task(usb)));

        defmt::info!("RTT logger ready");
        (ep_in, ep_data, ep_out)
    };

    #[cfg(not(feature = "rtt"))]
    let (ep_in, ep_data, ep_out) = {
        let (builder, ep_in, ep_data, ep_out) = usb::usb_device(p.USBD);
        // Consumes the builder and spawns the USB device task.
        defmt_serial::init(&mut spawner, builder);
        defmt::info!("USB serial logger initialized");
        (ep_in, ep_data, ep_out)
    };
    spawner.spawn(unwrap!(dfu_reset_task()));

    // MPSL is needed even without BLE, to coordinate flash access with the radio.
    usb::publish_startup("Initializing radio scheduler");

    let mpsl_p =
        mpsl::Peripherals::new(p.RTC0, p.TIMER0, p.TEMP, p.PPI_CH19, p.PPI_CH30, p.PPI_CH31);
    let lfclk_cfg = mpsl::raw::mpsl_clock_lfclk_cfg_t {
        source: mpsl::raw::MPSL_CLOCK_LF_SRC_RC as u8,
        rc_ctiv: mpsl::raw::MPSL_RECOMMENDED_RC_CTIV as u8,
        rc_temp_ctiv: mpsl::raw::MPSL_RECOMMENDED_RC_TEMP_CTIV as u8,
        accuracy_ppm: mpsl::raw::MPSL_DEFAULT_CLOCK_ACCURACY_PPM as u16,
        skip_wait_lfclk_started: mpsl::raw::MPSL_DEFAULT_SKIP_WAIT_LFCLK_STARTED != 0,
    };
    // Timeslots let nrf_mpsl::Flash schedule NVMC operations between radio events.
    static MPSL: StaticCell<mpsl::MultiprotocolServiceLayer<'_>> = StaticCell::new();
    static MPSL_SESSION: StaticCell<mpsl::SessionMem<1>> = StaticCell::new();
    let session_mem = MPSL_SESSION.init(mpsl::SessionMem::<1>::new());
    let mpsl = MPSL.init(
        mpsl::MultiprotocolServiceLayer::with_timeslots::<
            embassy_nrf::interrupt::typelevel::EGU0_SWI0,
            Irqs,
            1,
        >(mpsl_p, Irqs, lfclk_cfg, session_mem)
        .unwrap(),
    );
    spawner.spawn(unwrap!(mpsl_task(mpsl)));

    usb::publish_startup("Initializing Bluetooth controller");
    let sdc_p = sdc::Peripherals::new(
        p.PPI_CH17, p.PPI_CH18, p.PPI_CH20, p.PPI_CH21, p.PPI_CH22, p.PPI_CH23, p.PPI_CH24,
        p.PPI_CH25, p.PPI_CH26, p.PPI_CH27, p.PPI_CH28, p.PPI_CH29,
    );
    // nrf-sdc 0.4 needs about 61.9 KB for six central links with this buffer configuration,
    // measured off target. The old library's figure of 72,328 bytes was 10.8 KB above the same
    // measure, so this keeps headroom. A buffer larger than required only logs a warning.
    const SDC_MEMORY_SIZE: usize = 76_800;
    static SDC_MEM: StaticCell<sdc::Mem<SDC_MEMORY_SIZE>> = StaticCell::new();
    let sdc_mem = SDC_MEM.init(sdc::Mem::new());

    use embassy_nrf::mode::Async as RngAsync;
    static RNG: StaticCell<rng::Rng<'static, RngAsync>> = StaticCell::new();
    let rng: &'static mut rng::Rng<'static, RngAsync> = RNG.init(rng::Rng::new(p.RNG, Irqs));
    let mut seed = [0u8; 32];
    rng.fill_bytes(&mut seed).await;
    let sdc = sdc::Builder::new()
        .unwrap()
        .support_scan()
        .support_ext_scan()
        .support_central()
        .support_ext_central()
        .support_phy_update_central()
        .support_le_2m_phy()
        .central_count(odyssey_protocol::accessory::TOTAL_CAPACITY as u8)
        .unwrap()
        .buffer_cfg(
            DefaultPacketPool::MTU as u16,
            DefaultPacketPool::MTU as u16,
            (odyssey_protocol::accessory::TOTAL_CAPACITY * 3) as u8,
            (odyssey_protocol::accessory::TOTAL_CAPACITY * 3) as u8,
        )
        .unwrap()
        .build(sdc_p, rng, mpsl, &mut *sdc_mem)
        .unwrap();

    // Six tracker CoCs plus headroom for all six links' ATT/signalling channels.
    usb::publish_startup("Initializing Bluetooth host");
    static RESOURCES: StaticCell<
        trouble_host::HostResources<Pool, { odyssey_protocol::accessory::TOTAL_CAPACITY }, 24>,
    > = StaticCell::new();
    let resources = RESOURCES.init(trouble_host::HostResources::new());
    static STACK_CELL: StaticCell<trouble_host::Stack<'static, Controller, Pool>> =
        StaticCell::new();
    ble_crypto::init(seed);
    let address =
        trouble_host::Address::random(odyssey_protocol::control::ble_address(usb::device_serial()));
    let stack: &'static trouble_host::Stack<'static, Controller, Pool> = STACK_CELL.init(
        trouble_host::new(sdc, resources)
            .set_random_address(address)
            .build(),
    );

    red.set_high();

    // Flashes "blue" (LED2, P0.14) while pairing.
    let blue = embassy_nrf::gpio::Output::new(
        p.P0_14,
        embassy_nrf::gpio::Level::High,
        embassy_nrf::gpio::OutputDrive::Standard,
    );
    spawner.spawn(unwrap!(pairing::pairing_led_task(blue)));

    usb::publish_startup("Loading settings and bonds");
    let flash = nvmc_flash::init(mpsl, p.NVMC);
    let settings = storage::init_settings(&spawner, nvmc_flash::whole_flash(flash)).await;

    let active_connections = ACTIVE_CONNECTIONS.init(ActiveConnections::new());

    // Preloaded bonds let reconnects encrypt without re-pairing. ClearBonds
    // purges them from the host through HOST_MGMT_CH so no stale LTK survives.
    {
        let bonds = settings.get_all_bonds().await;
        for opt in bonds.slots.iter() {
            if let Some(bd) = opt {
                let info = ble::security::info_from_bonddata(bd);
                let _ = stack.add_bond_information(info);
            }
        }
    }
    for bond in settings.get_accessory_bonds().await.slots.iter().flatten() {
        if stack
            .add_bond_information(ble::security::info_from_bonddata(bond))
            .is_err()
        {
            warn!("Failed to preload accessory bond");
        }
    }

    usb::publish_startup("Starting USB control and Bluetooth services");
    let (rx, control, tx) = stack.runner().split();
    info!("Spawning host_rx_task");
    spawner.spawn(unwrap!(host_rx_task(rx)));
    info!("Spawning host_ctrl_task");
    spawner.spawn(unwrap!(host_ctrl_task(control)));
    info!("Spawning host_tx_task");
    spawner.spawn(unwrap!(host_tx_task(tx)));
    info!("Spawning host_mgmt_task");
    spawner.spawn(unwrap!(host_mgmt_task(stack, settings)));

    static DEVICE_PACKETS: StaticCell<DevicePacketChannel> = StaticCell::new();
    let device_packets = DEVICE_PACKETS.init(DevicePacketChannel::new());

    use ble::central::DEVICE_QUEUES;
    let device_queues = DEVICE_QUEUES.init(ble::central::DeviceQueues::new());

    let host = Host {
        settings,
        active_connections,
        device_queues,
    };
    spawner.spawn(unwrap!(usb_rx_task(ep_out, host)));
    // Both TX tasks share the control endpoint ep_in through EP_MUTEX.
    let ep_mutex = EP_MUTEX.init(embassy_sync::mutex::Mutex::new(Some(ep_in)));
    spawner.spawn(unwrap!(host_responses_tx_task(ep_mutex)));
    let data_ep_mutex = DATA_EP_MUTEX.init(embassy_sync::mutex::Mutex::new(Some(ep_data)));
    spawner.spawn(unwrap!(device_packets_tx_task(
        ep_mutex,
        RelayQueue::Control(&device_packets.control),
    )));
    spawner.spawn(unwrap!(device_packets_tx_task(
        data_ep_mutex,
        RelayQueue::Data(&device_packets.data),
    )));
    spawner.spawn(unwrap!(host::ep0_task(host)));
    spawner.spawn(unwrap!(ble::accessories::dispatcher(
        stack,
        settings,
        active_connections,
        spawner
    )));
    spawner.spawn(unwrap!(storage::accessory_bond_worker(settings)));
    info!("Starting BLE manager task");
    spawner.spawn(unwrap!(ble_task(
        device_packets,
        device_queues,
        settings,
        active_connections,
        stack,
        spawner,
    )));

    // Always-on active scan. Feeds the name cache and pairing detection.
    spawner.spawn(unwrap!(ble::pairing_scanner::background_scanner_task(
        stack
    )));
    spawner.spawn(unwrap!(ble::pairing_scanner::pairing_monitor_task(
        settings
    )));

    spawner.spawn(unwrap!(bond_storage_task(settings)));
    #[cfg(dongle_stage)]
    spawner.spawn(unwrap!(boot_confirmation_task(
        flash,
        p.WDT,
        watchdog_config,
        spawner,
    )));
}

#[embassy_executor::task]
async fn bond_storage_task(settings: &'static Settings) -> ! {
    use ble::security::{BOND_COMMANDS, BondCommand};
    use defmt::info;

    loop {
        let bond = match BOND_COMMANDS.receive().await {
            BondCommand::Store(bond) => bond,
            BondCommand::Clear => {
                // Stop every producer before dropping queued completions. No
                // store can interleave with the clears below: this task owns both.
                settings.scan_list_clear().await;
                ble::task_slots::stop_all().await;
                while BOND_COMMANDS.try_receive().is_ok() {}
                HOST_MGMT_CH.send(HostMgmtCmd::PurgeBonds).await;
                HOST_MGMT_DONE.wait().await;
                settings.bonds_clear().await;
                ble::central::clear_device_names();
                settings.clear_device_names().await;
                BONDS_CLEARED.signal(());
                continue;
            }
        };

        info!("Storing bond for device {:02x}...", bond.bd_addr);

        match settings.add_bond(bond).await {
            Ok(()) => {
                info!("Queued bond for device {:02x}", bond.bd_addr);

                let _ = settings.add_scan_target(bond.bd_addr).await;

                // Prefer DEVICE_NAMES, which sees every adv report including scan
                // responses, over PAIRING_FOUND_NAME, which may come from the primary
                // ADV_IND before the scan response carrying the name arrived.
                let paired_name = {
                    let cached = ble::central::get_cached_device_name(&bond.bd_addr);
                    let pairing = ble::central::get_pairing_name(&bond.bd_addr);
                    info!(
                        "bond_storage: cached_name={:?} pairing_name={:?}",
                        cached.as_str(),
                        pairing.as_str()
                    );
                    if cached.is_empty() { pairing } else { cached }
                };
                info!("bond_storage: paired_name={:?}", paired_name.as_str());
                if !paired_name.is_empty() {
                    settings.set_device_name(bond.bd_addr, &paired_name).await;
                    info!("bond_storage: queued device name");
                } else {
                    info!("bond_storage: no name to save");
                }

                if storage::commit_settings().await.is_err() {
                    defmt::error!("Failed to commit tracker bond");
                    pairing::report(Err(PairingError::Cancelled));
                    pairing::cancel();
                    continue;
                }

                pairing::report(Ok(BondedDevice {
                    addr: bond.bd_addr,
                    name: paired_name.into(),
                }));

                pairing::cancel();
                info!("Pairing mode exited after successful bonding");
            }
            Err(()) => {
                defmt::error!("Failed to store bond for device {:02x}", bond.bd_addr);
                pairing::report(Err(PairingError::BondsFull));
                pairing::cancel();
            }
        }
    }
}

#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static mpsl::MultiprotocolServiceLayer<'static>) -> ! {
    MPSL_STARTED.signal(());
    mpsl.run().await
}

#[cfg(feature = "rtt")]
#[embassy_executor::task]
async fn usb_device_task(usb: &'static mut embassy_usb::UsbDevice<'static, usb::UsbDriver>) -> ! {
    usb.run().await
}

#[embassy_executor::task]
async fn dfu_reset_task() -> ! {
    better_dfu::run_reset().await
}

#[cfg(dongle_stage)]
#[embassy_executor::task]
async fn boot_confirmation_task(
    flash: &'static nvmc_flash::FlashMutex,
    wdt: embassy_nrf::Peri<'static, peripherals::WDT>,
    watchdog_config: Option<WatchdogConfig>,
    spawner: Spawner,
) {
    let watchdog = match watchdog_config {
        Some(config)
            if config.timeout_ticks == better_boot::single_slot::WATCHDOG_TICKS
                && config.action_during_sleep == SleepConfig::Run =>
        {
            match Watchdog::try_new::<_, 1>(wdt, config) {
                Ok((_, [handle])) => Some(handle),
                Err(_) => {
                    warn!("Watchdog adoption failed");
                    return;
                }
            }
        }
        Some(_) => {
            warn!("Watchdog configuration mismatch");
            return;
        }
        None => None,
    };
    let boot_state = match nvmc_flash::boot_state(flash).await {
        Ok(state) => state,
        Err(_) => {
            warn!("Could not read app state");
            return;
        }
    };
    // A confirmed image feeds from boot. A trial feeds only once it has proved the host can
    // reach it, so an image that cannot receive its replacement falls back to DFU.
    if boot_state.is_trial() {
        if watchdog.is_none() {
            warn!("Trial image has no active watchdog");
            return;
        }
        MPSL_STARTED.wait().await;
        BLE_STARTED.wait().await;
        usb::usb_config_receiver()
            .get_and(|configured| *configured)
            .await;
        if nvmc_flash::confirm_pending(flash, &boot_state)
            .await
            .is_err()
        {
            warn!("Boot confirmation failed");
            return;
        }
    }
    if let Some(handle) = watchdog {
        spawner.spawn(unwrap!(watchdog_feed_task(handle)));
    }
}

#[cfg(dongle_stage)]
#[embassy_executor::task]
async fn watchdog_feed_task(mut handle: embassy_nrf::wdt::WatchdogHandle) -> ! {
    // Uptime after which earlier crashes no longer count towards a crash loop.
    const STABLE_SECONDS: u32 = 60;
    let mut uptime = 0_u32;
    loop {
        embassy_time::Timer::after(embassy_time::Duration::from_secs(1)).await;
        handle.feed();
        uptime = uptime.saturating_add(1);
        let retained = embassy_nrf::pac::POWER.gpregret2();
        if uptime == STABLE_SECONDS
            && !better_boot::single_slot::requests_dfu(retained.read().gpregret())
        {
            retained.write(|w| w.set_gpregret(0));
        }
    }
}

#[embassy_executor::task]
async fn host_rx_task(mut rx: trouble_host::prelude::RxRunner<'static, Controller, Pool>) -> ! {
    defmt::info!("host_rx_task: starting");
    loop {
        match rx.run_with_handler(&HOST_HANDLER).await {
            Ok(_) => defmt::warn!("host_rx_task: run() completed unexpectedly"),
            Err(_) => defmt::error!("host_rx_task: encountered an error"),
        }
    }
}

#[embassy_executor::task]
async fn host_ctrl_task(
    mut ctrl: trouble_host::prelude::ControlRunner<'static, Controller, Pool>,
) -> ! {
    defmt::info!("host_ctrl_task: starting");
    loop {
        match ctrl.run().await {
            Ok(_) => defmt::warn!("host_ctrl_task: run() completed unexpectedly"),
            Err(_) => defmt::error!("host_ctrl_task: encountered an error"),
        }
    }
}

#[embassy_executor::task]
async fn host_mgmt_task(
    stack: &'static trouble_host::Stack<'static, Controller, Pool>,
    settings: &'static Settings,
) -> ! {
    defmt::info!("host_mgmt_task: starting");
    loop {
        match HOST_MGMT_CH.receive().await {
            HostMgmtCmd::PurgeBonds => {
                // Include bonds paired just before cancellation, even if their
                // persistence notification was still queued or was cancelled.
                let mut purged = 0_u32;
                while let Some(identity) =
                    stack.with_bond_information(|bonds| bonds.first().map(|bond| bond.identity))
                {
                    if stack.remove_bond_information(identity).is_err() {
                        break;
                    }
                    purged += 1;
                }
                defmt::info!("host_mgmt: purged {} bond(s) from host DB", purged);
                for bond in settings.get_accessory_bonds().await.slots.iter().flatten() {
                    let _ = stack.add_bond_information(ble::security::info_from_bonddata(bond));
                }
                HOST_MGMT_DONE.signal(());
            }
            HostMgmtCmd::AddBond(bd) => {
                let info = ble::security::info_from_bonddata(&bd);
                let result = stack.add_bond_information(info).map_err(|_| ());
                HOST_MGMT_ADD_RESULT.signal(result);
            }
        }
    }
}

#[embassy_executor::task]
async fn host_tx_task(mut tx: trouble_host::prelude::TxRunner<'static, Controller, Pool>) -> ! {
    defmt::info!("host_tx_task: starting");
    loop {
        match tx.run().await {
            Ok(_) => defmt::warn!("host_tx_task: run() completed unexpectedly"),
            Err(_) => defmt::error!("host_tx_task: encountered an error"),
        }
    }
}

#[embassy_executor::task]
async fn ble_task(
    device_packets: &'static DevicePacketChannel,
    device_queues: &'static ble::central::DeviceQueues,
    settings: &'static Settings,
    active_connections: &'static ActiveConnections,
    stack: &'static trouble_host::Stack<'static, Controller, Pool>,
    spawner: Spawner,
) -> ! {
    defmt::info!("ble_task: Creating BleManager");
    let mut ble_manager = BleManager::new(
        device_packets,
        device_queues,
        settings,
        active_connections,
        stack,
        spawner,
    );
    defmt::info!("ble_task: Starting BleManager run loop");
    ble_manager.run().await
}

// Reads host commands from the bulk OUT endpoint, re-arming after every
// deconfigure. A deconfigure or bus reset disables the endpoint, which ends
// the pending read with `EndpointError::Disabled`.
#[embassy_executor::task]
async fn usb_rx_task(
    mut ep_out: embassy_nrf::usb::Endpoint<'static, embassy_nrf::usb::Out>,
    host: Host,
) {
    loop {
        info!("USB RX task: waiting for USB configuration");
        let mut cfg = usb::usb_config_receiver();
        if cfg.try_get().unwrap_or(false) {
        } else {
            cfg.changed_and(|&v| v).await;
        }

        let mut read_buf = [0u8; DONGLE_RX];

        loop {
            match EndpointOut::read_transfer(&mut ep_out, &mut read_buf).await {
                Ok(n) => {
                    host.handle_transfer(host::Link::Bulk, &read_buf[..n]).await;
                }
                Err(EndpointError::Disabled) => {
                    info!("USB RX: disabled, waiting for reconnection");
                    break;
                }
                Err(_e) => {
                    warn!("USB RX: read error");
                }
            }
        }
    }
}

// The bulk IN endpoint, shared by both USB TX tasks.
static EP_MUTEX: StaticCell<
    embassy_sync::mutex::Mutex<
        ThreadModeRawMutex,
        Option<embassy_nrf::usb::Endpoint<'static, embassy_nrf::usb::In>>,
    >,
> = StaticCell::new();

// Sends HOST_RESPONSES (responses, device list changes, accessory messages) on the IN endpoint.
#[embassy_executor::task]
async fn host_responses_tx_task(
    ep_mutex: &'static embassy_sync::mutex::Mutex<
        ThreadModeRawMutex,
        Option<embassy_nrf::usb::Endpoint<'static, embassy_nrf::usb::In>>,
    >,
) {
    let mut write_buf = [0u8; DONGLE_TX];

    loop {
        let mut cfg = usb::usb_config_receiver();
        if cfg.try_get().unwrap_or(false) {
        } else {
            cfg.changed_and(|&v| v).await;
        }
        info!("USB TX host task: configured");

        loop {
            let generation = ble::accessories::EPOCH.load(Ordering::Acquire);
            // Bounded wait so a deconfigure is noticed while idle.
            let response = match embassy_time::with_timeout(
                embassy_time::Duration::from_millis(250),
                embassy_futures::select::select(
                    ble::accessories::TX_RESET.wait(),
                    HOST_RESPONSES.receive(),
                ),
            )
            .await
            {
                Ok(embassy_futures::select::Either::First(())) => break,
                Ok(embassy_futures::select::Either::Second(msg)) => msg,
                Err(_) => {
                    if let Some(v) = cfg.try_get() {
                        if !v {
                            break;
                        }
                    }
                    continue;
                }
            };
            if host::update_only() && !host::update_only_response(&response) {
                continue;
            }
            let mut writer = Writer::new(&mut write_buf, DONGLE_TX);
            if writer.push(&response).is_err() {
                warn!("USB TX host: response exceeds transfer buffer");
                continue;
            }
            let data = writer.finish();

            // Hold the lock across the write. The other task then waits for the
            // endpoint instead of finding None and dropping its message.
            let mut ep_guard = match embassy_futures::select::select(
                ble::accessories::TX_RESET.wait(),
                ep_mutex.lock(),
            )
            .await
            {
                embassy_futures::select::Either::First(()) => break,
                embassy_futures::select::Either::Second(guard) => guard,
            };
            if ble::accessories::EPOCH.load(Ordering::Acquire) != generation {
                continue;
            }
            if let Some(endpoint) = &mut *ep_guard {
                let result = EndpointIn::write_transfer(endpoint, data, true).await;
                drop(ep_guard);
                if let Err(e) = result {
                    warn!(
                        "USB TX: error sending host response: {:?}",
                        defmt::Debug2Format(&e)
                    );
                    break;
                }
            } else {
                drop(ep_guard);
                warn!("USB TX host: endpoint not initialized");
            }
        }
        warn!("USB TX host task: deconfigured");
    }
}

static DATA_EP_MUTEX: StaticCell<
    embassy_sync::mutex::Mutex<
        ThreadModeRawMutex,
        Option<embassy_nrf::usb::Endpoint<'static, embassy_nrf::usb::In>>,
    >,
> = StaticCell::new();

/// The queue one relay writer drains.
enum RelayQueue {
    Control(&'static ble::DevicePacketQueue<4>),
    Data(&'static ble::DevicePacketQueue<12>),
}

impl RelayQueue {
    async fn receive(&self) -> ble::Transfer {
        match self {
            Self::Control(queue) => queue.receive().await,
            Self::Data(queue) => queue.receive().await,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Control(_) => "control",
            Self::Data(_) => "data",
        }
    }
}

// Forwards transfers from BLE units to the host. One instance writes control transfers on the
// control IN endpoint and one writes reports on the data IN endpoint, so neither waits on the
// other's endpoint.
#[embassy_executor::task(pool_size = 2)]
async fn device_packets_tx_task(
    ep_mutex: &'static embassy_sync::mutex::Mutex<
        ThreadModeRawMutex,
        Option<embassy_nrf::usb::Endpoint<'static, embassy_nrf::usb::In>>,
    >,
    queue: RelayQueue,
) {
    let mut write_buf = [0u8; DONGLE_TX];
    let name = queue.name();

    loop {
        let mut cfg = usb::usb_config_receiver();
        if cfg.try_get().unwrap_or(false) {
        } else {
            cfg.changed_and(|&v| v).await;
        }
        info!("USB TX {}: configured", name);

        let mut idle_count: u32 = 0;
        let mut tx_count: u32 = 0;
        loop {
            // Bounded wait so a deconfigure is noticed while idle.
            let msg = match embassy_time::with_timeout(
                embassy_time::Duration::from_millis(250),
                queue.receive(),
            )
            .await
            {
                Ok(transfer) => {
                    if host::update_only() && matches!(queue, RelayQueue::Data(_)) {
                        continue;
                    }
                    DongleToHost::from(transfer)
                }
                Err(_) => {
                    idle_count += 1;
                    // Log every 20 timeouts, about 5 s of idle.
                    if idle_count % 20 == 0 {
                        info!(
                            "USB TX {}: idle {}s, sent {}",
                            name,
                            idle_count / 4,
                            tx_count
                        );
                    }
                    if let Some(false) = cfg.try_get() {
                        break;
                    }
                    continue;
                }
            };
            idle_count = 0;
            if host::update_only() && !host::update_only_response(&msg) {
                continue;
            }
            let mut writer = Writer::new(&mut write_buf, DONGLE_TX);
            if writer.push(&msg).is_err() {
                warn!("USB TX {}: relay exceeds transfer buffer", name);
                continue;
            }
            let data = writer.finish();

            // Hold the lock across the write. The other task then waits for the
            // endpoint instead of finding None and dropping its message.
            let mut ep_guard = ep_mutex.lock().await;
            let Some(endpoint) = &mut *ep_guard else {
                warn!("USB TX {}: endpoint not initialized", name);
                continue;
            };
            if EndpointIn::write_transfer(endpoint, data, true)
                .await
                .is_ok()
            {
                tx_count += 1;
            } else {
                // A real driver error. The endpoint is likely disabled or stalled.
                warn!("USB TX {}: write failed after {} sent", name, tx_count);
                break;
            }
        }
        warn!("USB TX {} task: deconfigured", name);
    }
}
