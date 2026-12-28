//! Application firmware for the legacy ATSlite board: two PAJ7025 vision sensors (R2 and R3)
//! and an ICM-42688-P IMU, served over USB and BLE by legacy-common's object mode.

#![expect(
    unsafe_code,
    reason = "board entry owns linker SRAM, flash, and peripheral register access"
)]
#![no_main]
#![no_std]

use core::cell::RefCell;

use atslite_common::ota::{FlashSlots, Product};
use atslite_common::settings as shared_settings;
use atslite_common::startup_diagnostics::{self, Phase};
use better_dfu::application::DfuMarker;
use better_dfu::consts::DfuAttributes;
use better_dfu::{Control, ResetDeferred, usb_dfu};
use defmt_rtt as _;
use embassy_embedded_hal::adapter::BlockingAsync;
use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_nrf::gpio::{self, Input};
use embassy_nrf::mode::Async;
use embassy_nrf::nvmc::Nvmc;
use embassy_nrf::peripherals;
use embassy_nrf::twim::{self, Twim};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_time::{Delay, Timer};
use embassy_usb::msos;
use legacy_atslite::l2cap::AtsliteL2capChannels;
use legacy_atslite::pins::Board;
use legacy_atslite::platform::AtslitePlatform;
use legacy_atslite::pmic_leds::{LedIdx, LedState, PmicLedAnimator, PmicLedsHandle};
use legacy_atslite::{
    Irqs, ble, imu, nrf5340_init, power, power_button, power_state, split_board, utils,
};
use legacy_atslite_boot_api::BootConfirmation;
use legacy_common::object_mode::{ObjectModeContext, object_mode};
use legacy_common::odyssey_protocol::control::device::TransportMode;
use legacy_common::platform::Platform as _;
use legacy_common::{Paj, settings, usb};
use npm1300_rs::{self, NPM1300};
use static_cell::StaticCell;

const DEVICE_INTERFACE_GUID: &str = "{A4769731-EC56-49FF-9924-613E5B3D4D6C}";
const DFU_INTERFACE_GUID: &str = "{72DC6483-1013-4BC3-B1CF-6A02DDAEFCE5}";

const FIRMWARE_VERSION: [u32; 3] = odyssey_version::cargo_version!();
const FIRMWARE_VERSION_STRING: &str = odyssey_version::cargo_semver!();

unsafe extern "C" {
    static __bootloader_state_start: u32;
}

#[repr(C)]
struct BootStateRaw {
    magic: u32,
    active_slot: u8,
    pending_slot: u8,
    boot_counter: u8,
    _reserved: u8,
}

fn log_boot_state(label: &str) {
    // SAFETY: linker places the state words in readable flash; each volatile read covers one
    // initialized word.
    unsafe {
        let state_addr = &__bootloader_state_start as *const u32 as usize;
        defmt::info!("[bootlog {}] state_addr={:#010x}", label, state_addr);
        let flag = core::ptr::read_volatile(state_addr as *const u32);
        let state_word = core::ptr::read_volatile((state_addr + size_of::<u32>()) as *const u32);
        let state_struct =
            core::ptr::read_volatile((state_addr + size_of::<u32>()) as *const BootStateRaw);
        defmt::info!(
            "[bootlog {}] flag={:#010x}, state_word={:#010x}, active={}, pending={}, attempts={}",
            label,
            flag,
            state_word,
            state_struct.active_slot,
            state_struct.pending_slot,
            state_struct.boot_counter
        );
    }
}

// DFU runtime detach writes this marker so the bootloader enters DFU on the next reset.
struct AppDfuMarker<'a> {
    flash: &'a Mutex<NoopRawMutex, RefCell<Nvmc<'static>>>,
}

impl<'a> DfuMarker for AppDfuMarker<'a> {
    fn mark_dfu(&mut self) {
        defmt::info!("Dfu Detach");
        log_boot_state("before DFU request");

        let result = self.flash.lock(|flash_cell| {
            let mut flash = flash_cell.borrow_mut();
            BootConfirmation::request_dfu_with(&mut flash)
        });

        match result {
            Ok(()) => {
                defmt::info!("[dfu_runtime] flagged DFU requested - SUCCESS");
                log_boot_state("after DFU request");
            }
            Err(()) => {
                defmt::warn!("[dfu_runtime] flagged DFU requested - FAILED");
                log_boot_state("after DFU request FAILED");
            }
        }
    }
}

/// The general settings as object mode reads them. atslite-common stores them, as its device
/// control changes them too. This function and [`store_general`] name every field, so a new one
/// can't be left out.
fn load_general(stored: &shared_settings::GeneralSettings) -> settings::GeneralSettings {
    let shared_settings::GeneralSettings {
        transport_mode,
        impact_threshold,
        suppress_ms,
        accel_config,
        gyro_config,
        camera_model_nf,
        camera_model_wf,
        stereo_iso,
        name,
    } = stored.clone();
    settings::GeneralSettings {
        transport_mode,
        impact_threshold,
        suppress_ms,
        accel_config,
        gyro_config,
        camera_model_nf,
        camera_model_wf,
        stereo_iso,
        name,
    }
}

/// Persists object mode's general settings through atslite-common's flash node.
/// `Settings::write()` calls it for a `FlashSettings` request.
fn store_general(general: &settings::GeneralSettings) {
    let settings::GeneralSettings {
        transport_mode,
        impact_threshold,
        suppress_ms,
        accel_config,
        gyro_config,
        camera_model_nf,
        camera_model_wf,
        stereo_iso,
        name,
    } = general.clone();
    shared_settings::with_settings(|stored| {
        stored.general = shared_settings::GeneralSettings {
            transport_mode,
            impact_threshold,
            suppress_ms,
            accel_config,
            gyro_config,
            camera_model_nf,
            camera_model_wf,
            stereo_iso,
            name,
        };
        stored.general_write();
    });
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    defmt::info!("ATSlite board initialization starting...");

    defmt::info!("Calling nrf5340_init::init()...");
    let (_cp, p) = nrf5340_init::init();
    defmt::info!("nrf5340_init complete");

    defmt::info!("Initializing NVMC...");
    static NVMC: StaticCell<Mutex<NoopRawMutex, RefCell<Nvmc<'static>>>> = StaticCell::new();
    let nvmc = NVMC.init_with(|| Mutex::new(RefCell::new(Nvmc::new(p.NVMC))));
    defmt::info!("NVMC initialized");
    BootConfirmation::cache_boot_state();
    log_boot_state("at startup");
    spawner.spawn(
        atslite_common::ota::task(
            FlashSlots::new(nvmc, Product::LegacyAtslite),
            BootConfirmation::mark_booted,
        )
        .unwrap(),
    );

    defmt::info!("Splitting board peripherals...");
    let board: Board = split_board!(p);
    defmt::info!("Board peripherals split");

    defmt::info!("Initializing PMIC...");
    let mut twim_cfg = twim::Config::default();
    twim_cfg.frequency = twim::Frequency::K400;
    static TWIM_BUF: StaticCell<[u8; 0]> = StaticCell::new();
    let twim_buf = TWIM_BUF.init([0u8; 0]);
    defmt::info!("Creating TWIM...");
    let twim = Twim::new(
        p.SERIAL2,
        board.pmic.scl,
        board.pmic.sda,
        Irqs,
        twim_buf,
        twim_cfg,
    );
    defmt::info!("TWIM created");

    static PMIC: StaticCell<AsyncMutex<NoopRawMutex, NPM1300<Twim<'static, Async>, Delay>>> =
        StaticCell::new();
    defmt::info!("Creating NPM1300...");
    let mut pmic_dev = NPM1300::new(twim, Delay);
    defmt::info!("Running pmic_setup...");
    power::pmic_setup(&mut pmic_dev).await.unwrap();
    defmt::info!("Running configure_and_start_charging...");
    power::configure_and_start_charging(
        &mut pmic_dev,
        npm1300_rs::sysreg::VbusInCurrentLimit::MA100,
    )
    .await
    .unwrap();
    defmt::info!("PMIC configured");
    let pmic = PMIC.init(AsyncMutex::new(pmic_dev));

    defmt::info!("Spawning pmic_irq_task...");
    spawner.spawn(pmic_irq_task(board.pmic.irq, pmic).unwrap());

    defmt::info!("Creating PmicLedAnimator...");
    let (anim, pmic_leds) = PmicLedAnimator::new(pmic, LedIdx::Ch0, LedIdx::Ch1, LedIdx::Ch2)
        .await
        .unwrap();
    defmt::info!("Spawning led_task...");
    spawner.spawn(led_task(anim).unwrap());

    atslite_common::watchdog::spawn_feeder(&spawner, p.WDT0);
    let l2cap_channels = AtsliteL2capChannels::new();

    defmt::info!("Power button handling...");
    let mut pwr_btn = Input::new_async(board.pmic.pwr_btn, Irqs, gpio::Pull::Up);
    defmt::info!("handle_boot_vbus_policy...");
    power::handle_boot_vbus_policy(pmic, pmic_leds)
        .await
        .unwrap();
    defmt::info!("handle_pending_ship...");
    power::handle_pending_ship(pmic, pmic_leds, &mut pwr_btn)
        .await
        .unwrap();
    defmt::info!("Setting LED state TurningOn...");
    pmic_leds.set_state(LedState::TurningOn);
    let pwr_btn_task = pwr_btn;
    defmt::info!("Spawning power_button_task...");
    spawner.spawn(power_button_task(pwr_btn_task, pmic, pmic_leds).unwrap());
    defmt::info!("Power tasks spawned");

    Phase::Sensors.publish();
    defmt::info!("Initializing PAJ sensors...");
    let mut paj_cfg = embassy_nrf::spim::Config::default();
    paj_cfg.frequency = embassy_nrf::spim::Frequency::M8;
    paj_cfg.mode = embassy_nrf::spim::MODE_3;
    paj_cfg.bit_order = embassy_nrf::spim::BitOrder::LsbFirst;

    // Each sensor's register SPI master and image SPI slave share one peripheral and its pins.
    // Register mode borrows them; image mode takes them back once both sensors are dropped.
    let mut r2_bus = (
        p.SERIAL0,
        board.paj7025r2.sck,
        board.paj7025r2.mosi,
        board.paj7025r2.miso,
        board.paj7025r2.cs,
    );
    let mut r3_bus = (
        p.SERIAL1,
        board.paj7025r3.sck,
        board.paj7025r3.mosi,
        board.paj7025r3.miso,
        board.paj7025r3.cs,
    );

    defmt::info!("Creating SPI devices...");
    let dev_r2 = legacy_common::utils::make_spi_dev(
        r2_bus.0.reborrow(),
        Irqs,
        r2_bus.1.reborrow(),
        r2_bus.2.reborrow(),
        r2_bus.3.reborrow(),
        r2_bus.4.reborrow(),
        paj_cfg.clone(),
    );
    defmt::info!("SPI dev_r2 created");
    let dev_r3 = legacy_common::utils::make_spi_dev(
        r3_bus.0.reborrow(),
        Irqs,
        r3_bus.1.reborrow(),
        r3_bus.2.reborrow(),
        r3_bus.3.reborrow(),
        r3_bus.4.reborrow(),
        paj_cfg,
    );
    defmt::info!("SPI dev_r3 created");

    defmt::info!("Waiting 1ms...");
    Timer::after_millis(1).await;
    defmt::info!("Timer done");

    defmt::info!("Initializing PAJ7025R2...");
    let mut paj7025r2 = Paj::init(dev_r2).await.unwrap();
    defmt::info!("Initializing PAJ7025R3...");
    let mut paj7025r3 = Paj::init(dev_r3).await.unwrap();
    defmt::info!("Configuring PAJ sensors...");
    paj7025r2.init_settings(true, 0x10, 0x00).await.unwrap();
    paj7025r3.init_settings(true, 0x10, 0x02).await.unwrap();
    defmt::info!("PAJ sensors configured");

    let paj_r2_mutex = AsyncMutex::<NoopRawMutex, _>::new(paj7025r2);
    let paj_r3_mutex = AsyncMutex::<NoopRawMutex, _>::new(paj7025r3);

    // ICM42688 IMU.
    defmt::info!("Initializing IMU...");
    // SAFETY: nRF5340 erratum workaround writes its specified register at fixed address.
    unsafe {
        // Erratum 135 workaround, required before SPIM4 initialization.
        (0x5000_ac04 as *mut u32).write_volatile(1);
    }
    // Without the IMU the unit still brings up USB and the OTA channel. See the Lite1.
    let (imu, imu_int) = imu::init(
        p.SPIM4,
        board.icm42688v.cs,
        board.icm42688v.sck,
        board.icm42688v.miso,
        board.icm42688v.mosi,
        board.icm42688v.int1,
        board.icm42688v.clkin,
        p.TIMER1, // TIMER0 is reserved for object mode
        p.PPI_CH0,
        p.GPIOTE_CH0,
    )
    .await
    .unzip();
    let imu_ok = imu.is_some();
    if !imu_ok {
        Phase::ImuError.publish();
        atslite_common::ota::BOOT_FAILED.signal(());
    }

    // The control task answers bonds and pairing on the legacy USB link.
    atslite_common::device_control::register_usb_sink(usb::try_send_reply);

    static DFU_STATE: StaticCell<Control<AppDfuMarker<'static>, ResetDeferred>> = StaticCell::new();
    let dfu_state = DFU_STATE.init(Control::new(
        AppDfuMarker { flash: nvmc },
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
        ResetDeferred,
    ));

    let vbus = embassy_nrf::usb::vbus_detect::HardwareVbusDetect::new(Irqs);
    let (usb_dev, usb_snd, usb_rcv, usb_cfg) = usb::usb_device(
        AtslitePlatform::PRODUCT as u16,
        utils::device_id(),
        FIRMWARE_VERSION,
        odyssey_version::cargo_semver!(),
        DEVICE_INTERFACE_GUID,
        p.USBD,
        Irqs,
        vbus,
        |builder| {
            startup_diagnostics::register(builder, None);
            // DFU runtime interface, for detach.
            usb_dfu(
                builder,
                dfu_state,
                embassy_time::Duration::from_millis(2500),
                |func| {
                    func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
                    func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
                        "DeviceInterfaceGUIDs",
                        msos::PropertyData::RegMultiSz(&[DFU_INTERFACE_GUID]),
                    ));
                },
            );
        },
    );
    spawner.spawn(usb::run_usb(usb_dev).unwrap());
    spawner.spawn(dfu_reset_task().unwrap());

    Phase::Settings.publish();
    let nvmc_async = nvmc.lock(|_f| {
        // SAFETY: All NVMC access runs on the thread executor and uses blocking operations.
        BlockingAsync::new(unsafe { Nvmc::new(peripherals::NVMC::steal()) })
    });
    shared_settings::init_core(&spawner, nvmc_async).await;

    // The legacy nodes and atslite-common's nodes share the worker's list, so loading them
    // together costs one flash read.
    let (settings_ref, mut atslite_settings) = join(
        settings::init_legacy_settings(&shared_settings::STORE, store_general),
        shared_settings::init_nodes(shared_settings::GeneralSettings::two_cameras),
    )
    .await;
    atslite_settings.general = atslite_settings.general.with_two_cameras();
    Phase::SensorSettings.publish();
    {
        let mut r2 = paj_r2_mutex.lock().await;
        let mut r3 = paj_r3_mutex.lock().await;
        settings_ref.apply(&mut r2, &mut r3).await.unwrap();
    }

    settings_ref.general = load_general(&atslite_settings.general);
    shared_settings::publish(atslite_settings);

    log_boot_state("after settings init");
    defmt::info!("Settings initialization complete");

    spawner.spawn(
        legacy_atslite::device_control_task::device_control_task(
            FIRMWARE_VERSION_STRING,
            AtslitePlatform::PRODUCT as u16,
            active_transport,
        )
        .unwrap(),
    );

    // Raise the PMIC current limit each time USB enumerates.
    spawner.spawn(usb_pmic_config_task(usb_cfg, pmic).unwrap());

    // Seed for trouble-host's PRNG. CryptoCell has to be disabled afterwards or
    // the CPU cannot sleep.
    defmt::info!("Generating BLE seed from CryptoCell...");
    let ble_seed = {
        let mut seed = [0u8; 32];
        // The accelerator powers down when the driver is dropped.
        embassy_nrf::crypto::rng::Rng::new_blocking(p.CRYPTO_RNG).blocking_fill_bytes(&mut seed);
        defmt::info!("Seed generated");
        seed
    };

    if !settings_ref.general.name.is_empty() {
        ble::peripheral::set_device_name_initial(settings_ref.general.name.as_str());
    }
    let controller = ble::host::init(embassy_nrf::ipc::Ipc::new(p.IPC, Irqs)).await;
    spawner.spawn(ble_task(controller, ble_seed).unwrap());

    defmt::info!("Spawning power_state_task...");
    spawner.spawn(
        power_state::power_state_task(
            pmic,
            pmic_leds,
            &legacy_atslite::battery_model::BATTERY_MODEL,
        )
        .unwrap(),
    );

    let fod = legacy_common::fodtrigger::FodTrigger::new(
        board.paj7025r2.fod,
        board.paj7025r3.fod,
        p.GPIOTE_CH1,
        p.GPIOTE_CH2,
        p.TIMER0,
        p.PPI_CH1,
        p.PPI_CH2,
        embassy_nrf::timer::Frequency::F1MHz,
        5,
        2,
    );
    let ctx = ObjectModeContext::<AtslitePlatform> {
        paj7025r2: &paj_r2_mutex,
        paj7025r3: &paj_r3_mutex,
        fod,
        imu,
        imu_int,
        usb_snd,
        usb_rcv,
        usb_configured: usb_cfg,
        settings: settings_ref,
        l2cap_channels,
        data_mode: active_transport,
        firmware_version_string: FIRMWARE_VERSION_STRING,
        battery_soc: &power_state::SOC_PERCENT,
        battery_charging: &power_state::VBUS_PRESENT,
    };

    defmt::info!("Initialization complete; entering object mode");
    if imu_ok {
        Phase::Tracking.publish();
        atslite_common::ota::TRACKING_STARTED.signal(());
    } else {
        // Settings, the net core and the services have published their phases since the IMU failed.
        Phase::ImuError.publish();
    }
    let handoff = match object_mode(ctx).await {
        Ok(handoff) => handoff,
        Err(e) => {
            atslite_common::ota::BOOT_FAILED.signal(());
            Phase::TrackingError.publish();
            defmt::error!(
                "object_mode exited with error: {:?}",
                defmt::Debug2Format(&e)
            );
            loop {
                Timer::after_secs(1).await;
            }
        }
    };
    // The sensors hold the register SPI borrows; dropping them frees the buses for image mode.
    drop(paj_r2_mutex);
    drop(paj_r3_mutex);
    legacy_common::image_mode::run::<AtslitePlatform>(handoff, move |camera| {
        let mut config = embassy_nrf::spis::Config::default();
        config.mode = embassy_nrf::spis::MODE_3;
        if camera == odyssey_protocol::Port::Nf {
            let (serial, sck, mosi, _miso, cs) = r2_bus;
            embassy_nrf::spis::Spis::new_rxonly(serial, sck, mosi, cs, Irqs, config)
        } else {
            let (serial, sck, mosi, _miso, cs) = r3_bus;
            embassy_nrf::spis::Spis::new_rxonly(serial, sck, mosi, cs, Irqs, config)
        }
    })
    .await
}

#[embassy_executor::task]
async fn dfu_reset_task() -> ! {
    better_dfu::run_reset().await
}

#[embassy_executor::task]
async fn pmic_irq_task(
    irq_pin: embassy_nrf::Peri<'static, peripherals::P0_05>,
    pmic: &'static AsyncMutex<NoopRawMutex, NPM1300<Twim<'static, Async>, Delay>>,
) {
    let mut irq = Input::new_async(irq_pin, Irqs, gpio::Pull::None);

    let event = async || irq.wait_for_high().await;
    let Err(error) = atslite_common::vbus_limit::follow_vbus(pmic, event).await;
    defmt::panic!("PMIC access failed: {:?}", defmt::Debug2Format(&error));
}

#[embassy_executor::task]
async fn led_task(mut anim: PmicLedAnimator<'static, Twim<'static, Async>, Delay>) -> ! {
    anim.run().await
}

#[embassy_executor::task]
async fn power_button_task(
    btn: Input<'static, Async>,
    pmic: &'static AsyncMutex<NoopRawMutex, NPM1300<Twim<'static, Async>, Delay>>,
    leds: &'static PmicLedsHandle,
) {
    power_button::power_button_loop(btn, pmic, leds).await;
}

#[embassy_executor::task]
async fn ble_task(controller: ble::host::BleController, seed: [u8; 32]) {
    ble::run(controller, seed, "ATS USB", b"ATS").await;
}

#[embassy_executor::task]
async fn usb_pmic_config_task(
    configured: usb::UsbConfigHandle,
    pmic: &'static AsyncMutex<NoopRawMutex, NPM1300<Twim<'static, Async>, Delay>>,
) -> ! {
    atslite_common::vbus_limit::raise_for_each_connection(
        pmic,
        || configured.wait_until_active(),
        || configured.wait_until_inactive(),
    )
    .await
}

fn active_transport() -> TransportMode {
    atslite_transport::report_transport(usb::is_active())
}
