//! Firmware for the marker board, which drives the marker outputs and the status LED.
//!
//! Standalone boards use the button to switch the markers on and off.
//! Both builds support USB DFU. Only the developer build includes Bluetooth.

#![no_std]
#![no_main]
#![expect(
    unsafe_code,
    reason = "Cortex-M exception entrypoints require unsafe signatures"
)]

#[cfg(any(
    all(feature = "standalone", feature = "dev-ble"),
    not(any(feature = "standalone", feature = "dev-ble"))
))]
compile_error!("Select exactly one marker firmware: standalone or dev-ble");

#[cfg(feature = "dev-ble")]
mod ble;
mod hardware;

use core::cell::{Cell, RefCell};
#[cfg(feature = "dev-ble")]
use core::sync::atomic::{AtomicBool, Ordering};

use better_dfu::consts::DfuAttributes;
use better_dfu::{Reset, application};
use embassy_boot::{AlignedBuffer, BlockingFirmwareUpdater, FirmwareUpdaterConfig};
use embassy_executor::Spawner;
#[cfg(feature = "dev-ble")]
use embassy_futures::select::{Either3, select3};
use embassy_nrf::config::{HfclkSource, LfclkSource};
use embassy_nrf::interrupt::Priority;
use embassy_nrf::interrupt::typelevel::Interrupt;
use embassy_nrf::nvmc::Nvmc;
use embassy_nrf::usb::Driver;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use embassy_usb::types::StringIndex;
use embassy_usb::{Builder, msos};
use firmware_image::manufacturing::{Product, usb_serial_from_flash};
use hardware::{DEVICE_INTERFACE_GUIDS, Irqs, Markers, force_markers_off, reset_safe};
#[cfg(feature = "dev-ble")]
use marker_control_board::link::{
    ADVERTISED, OTA_COMMIT_REQUEST, OTA_COMMIT_RESULT, OTA_CONFIRM_REQUEST, OTA_CONFIRMED,
    OTA_RESET_REQUEST, OTA_TRIAL, OWNER_BONDS,
};
#[cfg(feature = "dev-ble")]
use nrf_sdc::{self as sdc, mpsl};
use odyssey_protocol::usb_diagnostics::{
    PRODUCT_SERIAL_INDEX, STARTUP_INDEX, STARTUP_PREFIX, STARTUP_READY, VERSION_INDEX,
};
#[cfg(feature = "dev-ble")]
use static_cell::StaticCell;

const FIRMWARE_VERSION: [u32; 3] = odyssey_version::cargo_version!();
const FIRMWARE_BCD_DEVICE: u16 = odyssey_version::firmware_bcd_device(FIRMWARE_VERSION[0]);

/// How far the board has started, as USB diagnostics show it.
#[derive(Clone, Copy)]
enum Startup {
    Starting,
    OutputsFailed,
    #[cfg(feature = "dev-ble")]
    StartingController,
    #[cfg(feature = "dev-ble")]
    StartingServices,
    #[cfg(not(feature = "dev-ble"))]
    Manual,
}

static STARTUP: Mutex<CriticalSectionRawMutex, Cell<Startup>> =
    Mutex::new(Cell::new(Startup::Starting));

fn publish_startup(phase: Startup) {
    STARTUP.lock(|startup| startup.set(phase));
}

struct Diagnostics {
    version: StringIndex,
    startup: StringIndex,
    product_serial: Option<&'static str>,
    text: heapless::String<80>,
}

impl embassy_usb::Handler for Diagnostics {
    fn get_string(&mut self, index: StringIndex, _: u16) -> Option<&str> {
        if index == self.version {
            return Some(odyssey_version::cargo_semver!());
        }
        if u8::from(index) == PRODUCT_SERIAL_INDEX {
            return self.product_serial;
        }
        if index != self.startup {
            return None;
        }
        self.text.clear();
        self.text.push_str(STARTUP_PREFIX).ok()?;
        let (text, ready) = match STARTUP.lock(Cell::get) {
            Startup::OutputsFailed => ("Marker output initialization failed", false),
            #[cfg(feature = "dev-ble")]
            Startup::Starting => ("Initializing radio scheduler", false),
            #[cfg(feature = "dev-ble")]
            Startup::StartingController => ("Initializing Bluetooth controller", false),
            #[cfg(feature = "dev-ble")]
            Startup::StartingServices if ADVERTISED.load(Ordering::Relaxed) => {
                ("Bluetooth and output services started", true)
            }
            #[cfg(feature = "dev-ble")]
            Startup::StartingServices => ("Starting Bluetooth and output services", false),
            #[cfg(not(feature = "dev-ble"))]
            Startup::Starting => ("Starting manual control", false),
            #[cfg(not(feature = "dev-ble"))]
            Startup::Manual => ("Manual control (Bluetooth disabled)", true),
        };
        self.text.push_str(text).ok()?;
        if ready {
            self.text.push_str(STARTUP_READY).ok()?;
        }
        Some(self.text.as_str())
    }
}

struct SafeDfuMarker;
struct DeferredDfuReset;
static DFU_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();

#[cfg(feature = "dev-ble")]
static DFU_PENDING: AtomicBool = AtomicBool::new(false);

impl Reset for DeferredDfuReset {
    fn sys_reset(&self) {
        DFU_REQUEST.signal(());
    }
}

impl application::DfuMarker for SafeDfuMarker {
    fn mark_dfu(&mut self) {
        #[cfg(feature = "dev-ble")]
        DFU_PENDING.store(true, Ordering::Relaxed);
        force_markers_off();
        #[cfg(feature = "dev-ble")]
        ble::CHANGED.signal(());
    }
}

#[cfg(not(feature = "dev-ble"))]
embassy_nrf::bind_interrupts!(struct VbusIrqs {
    CLOCK_POWER => embassy_nrf::usb::vbus_detect::InterruptHandler;
});

#[cfg(feature = "dev-ble")]
embassy_nrf::bind_interrupts!(struct RadioIrqs {
    CLOCK_POWER => mpsl::ClockInterruptHandler, embassy_nrf::usb::vbus_detect::InterruptHandler;
    EGU0_SWI0 => mpsl::LowPrioInterruptHandler;
    RADIO => mpsl::HighPrioInterruptHandler;
    TIMER0 => mpsl::HighPrioInterruptHandler;
    RTC0 => mpsl::HighPrioInterruptHandler;
});

#[cfg(feature = "dev-ble")]
#[embassy_executor::task]
async fn mpsl_task(mpsl: &'static mpsl::MultiprotocolServiceLayer<'static>) -> ! {
    mpsl.run().await
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    force_markers_off();
    hardware::clear_reset_reason();
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = HfclkSource::ExternalXtal;
    // The BC833M module carries a 20 ppm 32.768 kHz crystal and its load capacitors.
    config.lfclk_source = LfclkSource::ExternalXtal;
    config.time_interrupt_priority = Priority::P6;
    let p = embassy_nrf::init(config);
    embassy_nrf::interrupt::typelevel::USBD::set_priority(Priority::P6);
    embassy_nrf::interrupt::typelevel::TWISPI0::set_priority(Priority::P6);
    let mut twi_buffer = [0; 2];
    let mut markers = Markers::new(
        hardware::MarkerPins {
            output_1: p.P0_15,
            output_2: p.P1_09,
            output_3: p.P0_17,
            output_4: p.P0_20,
            twi: p.TWISPI0,
            scl: p.P0_09,
            sda: p.P0_10,
        },
        &mut twi_buffer,
    );
    let button = embassy_nrf::gpio::Input::new(p.P0_11, embassy_nrf::gpio::Pull::Up);
    let (usbd, mut nvmc) = (p.USBD, p.NVMC);
    // A transient NAK at startup needn't cause a trial rollback.
    let hardware_ready = (0..3).any(|_| markers.configure_off().is_ok());
    if !hardware_ready {
        publish_startup(Startup::OutputsFailed);
    }

    {
        let flash = Mutex::new(RefCell::new(Nvmc::new(nvmc.reborrow())));
        let fw_config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash, &flash);
        let mut aligned = AlignedBuffer([0; 4]);
        let mut updater = BlockingFirmwareUpdater::new(fw_config, &mut aligned.0);
        #[cfg(feature = "dev-ble")]
        let trial = {
            let state = updater.get_state().unwrap_or_else(|_| reset_safe());
            let trial = state == embassy_boot::State::Swap && better_ota::host_trial();
            OTA_TRIAL.store(trial, Ordering::Release);
            trial
        };
        #[cfg(not(feature = "dev-ble"))]
        let trial = false;
        if hardware_ready && !trial && updater.mark_booted().is_err() {
            reset_safe();
        }
    }

    let serial = hardware::serial_number();
    let Ok(serial) = core::str::from_utf8(&serial) else {
        reset_safe()
    };
    let mut config = embassy_usb::Config::new(0x1915, 0x5213);
    config.manufacturer = Some("Odyssey Arm");
    config.product = Some("Odyssey Marker Control Board");
    config.serial_number = Some(serial);
    config.device_release = FIRMWARE_BCD_DEVICE;
    config.max_packet_size_0 = 64;
    #[cfg(feature = "dev-ble")]
    let vbus = HardwareVbusDetect::new(RadioIrqs);
    #[cfg(not(feature = "dev-ble"))]
    let vbus = HardwareVbusDetect::new(VbusIrqs);
    let driver = Driver::new(usbd, Irqs, vbus);
    let mut config_descriptor = [0; 256];
    let mut bos_descriptor = [0; 256];
    let mut msos_descriptor = [0; 512];
    let mut control_buf = [0; 256];
    let mut state =
        application::Control::new(SafeDfuMarker, DfuAttributes::WILL_DETACH, DeferredDfuReset);
    let mut diagnostics;
    let mut builder = Builder::new(
        driver,
        config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buf,
    );
    let version = builder.string();
    let startup = builder.string();
    assert_eq!(u8::from(builder.string()), PRODUCT_SERIAL_INDEX);
    assert_eq!(
        (u8::from(version), u8::from(startup)),
        (VERSION_INDEX, STARTUP_INDEX)
    );
    diagnostics = Diagnostics {
        version,
        startup,
        product_serial: usb_serial_from_flash(Product::Marker),
        text: heapless::String::new(),
    };
    builder.handler(&mut diagnostics);
    builder.msos_descriptor(msos::windows_version::WIN8_1, 2);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
    ));
    application::usb_dfu(
        &mut builder,
        &mut state,
        Duration::from_millis(1000),
        |func| {
            func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
            func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
                "DeviceInterfaceGUIDs",
                msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
            ));
        },
    );
    let mut usb = builder.build();
    #[cfg(not(feature = "dev-ble"))]
    let services = async {
        use embassy_futures::select::select;
        use embassy_time::Instant;
        use marker_control_board::{ButtonAction, Led, PowerButton};

        let _ = spawner;
        let controls = async {
            if !hardware_ready {
                core::future::pending::<()>().await;
            }
            let mut clicks = PowerButton::default();
            let mut on = false;
            let _ = markers.set_led(Led::manual(on).bits());
            publish_startup(Startup::Manual);
            loop {
                let low = button.is_low();
                Timer::after_millis(30).await;
                if low == button.is_low()
                    && clicks.observe(low, Instant::now().as_millis()) == Some(ButtonAction::Click)
                {
                    on = !on;
                    if markers.set(on).is_err() {
                        reset_safe();
                    }
                    let _ = markers.set_led(Led::manual(on).bits());
                }
            }
        };
        select(DFU_REQUEST.wait(), controls).await;
        if hardware_ready {
            let _ = markers.set(false);
            let _ = markers.set_led(Led::White.bits());
        }
        let flash = Mutex::new(RefCell::new(Nvmc::new(nvmc)));
        let fw_config = FirmwareUpdaterConfig::from_linkerfile_blocking(&flash, &flash);
        let mut aligned = AlignedBuffer([0; 4]);
        let mut updater = BlockingFirmwareUpdater::new(fw_config, &mut aligned.0);
        if updater.mark_dfu().is_err() {
            reset_safe();
        }
        Timer::after_millis(u64::from(better_dfu::USB_STATUS_GRACE_MS)).await;
        reset_safe();
    };
    #[cfg(feature = "dev-ble")]
    let services = async {
        use embassy_boot::FirmwareUpdater;
        use embassy_embedded_hal::flash::partition::Partition;
        use embassy_sync::blocking_mutex::raw::NoopRawMutex;
        use embassy_sync::mutex::Mutex as AsyncMutex;
        use embassy_time::with_timeout;

        let mpsl_p =
            mpsl::Peripherals::new(p.RTC0, p.TIMER0, p.TEMP, p.PPI_CH19, p.PPI_CH30, p.PPI_CH31);
        let lfclk_cfg = mpsl::raw::mpsl_clock_lfclk_cfg_t {
            source: mpsl::raw::MPSL_CLOCK_LF_SRC_XTAL as u8,
            rc_ctiv: 0,
            rc_temp_ctiv: 0,
            // Crystal's 20 ppm plus temperature and ageing margin.
            // Matches the nRF Connect SDK's 50 ppm default.
            accuracy_ppm: 50,
            skip_wait_lfclk_started: mpsl::raw::MPSL_DEFAULT_SKIP_WAIT_LFCLK_STARTED != 0,
        };
        static MPSL: StaticCell<mpsl::MultiprotocolServiceLayer<'_>> = StaticCell::new();
        static TIMESLOTS: StaticCell<mpsl::SessionMem<1>> = StaticCell::new();
        let Ok(service) = mpsl::MultiprotocolServiceLayer::with_timeslots(
            mpsl_p,
            RadioIrqs,
            lfclk_cfg,
            TIMESLOTS.init(mpsl::SessionMem::new()),
        ) else {
            reset_safe();
        };
        let mpsl = MPSL.init(service);
        let Ok(task) = mpsl_task(mpsl) else {
            reset_safe();
        };
        spawner.spawn(task);
        let flash = AsyncMutex::<NoopRawMutex, _>::new(mpsl::Flash::take(mpsl, nvmc));
        let fw_config = FirmwareUpdaterConfig::from_linkerfile(&flash, &flash);
        let mut aligned = AlignedBuffer([0; 4]);
        let updater =
            AsyncMutex::<NoopRawMutex, _>::new(FirmwareUpdater::new(fw_config, &mut aligned.0));
        let radio = async {
            if !hardware_ready {
                core::future::pending::<()>().await;
            }
            publish_startup(Startup::StartingController);
            let sdc_p = sdc::Peripherals::new(
                p.PPI_CH17, p.PPI_CH18, p.PPI_CH20, p.PPI_CH21, p.PPI_CH22, p.PPI_CH23, p.PPI_CH24,
                p.PPI_CH25, p.PPI_CH26, p.PPI_CH27, p.PPI_CH28, p.PPI_CH29,
            );
            let mut rng = embassy_nrf::rng::Rng::new_blocking(p.RNG);
            let mut seed = [0; 32];
            rng.blocking_fill_bytes(&mut seed);
            let mut mem = sdc::Mem::<8192>::new();
            let Ok(builder) = sdc::Builder::new()
                .and_then(|builder| {
                    builder
                        .support_adv()
                        .support_peripheral()
                        .peripheral_count(1)
                })
                .and_then(|builder| builder.buffer_cfg(27, 27, 3, 3))
            else {
                reset_safe();
            };
            let Ok(controller) = builder.build(sdc_p, &mut rng, mpsl, &mut mem) else {
                reset_safe();
            };
            publish_startup(Startup::StartingServices);
            embassy_futures::join::join3(
                ble::run(
                    controller,
                    Partition::new(
                        &flash,
                        OWNER_BONDS.start,
                        OWNER_BONDS.end - OWNER_BONDS.start,
                    ),
                    &flash,
                    seed,
                ),
                ble::outputs(markers),
                ble::button(button),
            )
            .await;
        };
        let detach = async {
            loop {
                // An update that is ready goes first. A DFU request that comes with it or while
                // it is being marked waits, and is only answered if the update fails.
                match select3(
                    OTA_COMMIT_REQUEST.wait(),
                    DFU_REQUEST.wait(),
                    OTA_CONFIRM_REQUEST.wait(),
                )
                .await
                {
                    Either3::First(()) => {
                        DFU_PENDING.store(true, Ordering::Release);
                        force_markers_off();
                        ble::CHANGED.signal(());
                        let committed = updater.lock().await.mark_updated().await.is_ok();
                        if !committed {
                            DFU_PENDING.store(false, Ordering::Release);
                        }
                        OTA_COMMIT_RESULT.signal(committed);
                        if committed {
                            // The session asks for the reset once its answer is out. If it fails
                            // before that, nobody asks, and the markers would stay off.
                            let _ = with_timeout(Duration::from_secs(5), OTA_RESET_REQUEST.wait())
                                .await;
                            reset_safe();
                        }
                    }
                    Either3::Second(()) => {
                        DFU_PENDING.store(true, Ordering::Release);
                        force_markers_off();
                        ble::CHANGED.signal(());
                        if updater.lock().await.mark_dfu().await.is_err() {
                            reset_safe();
                        }
                        Timer::after_millis(u64::from(better_dfu::USB_STATUS_GRACE_MS)).await;
                        reset_safe();
                    }
                    Either3::Third(()) => {
                        if updater.lock().await.mark_booted().await.is_err() {
                            reset_safe();
                        }
                        OTA_TRIAL.store(false, Ordering::Release);
                        OTA_CONFIRMED.signal(());
                        ble::CHANGED.signal(());
                    }
                }
            }
        };
        let timeout = async {
            if OTA_TRIAL.load(Ordering::Acquire) {
                Timer::after_secs(better_ota::HOST_CONFIRM_TIMEOUT_SECS).await;
                if OTA_TRIAL.load(Ordering::Acquire) {
                    reset_safe();
                }
            }
        };
        embassy_futures::join::join3(radio, detach, timeout).await;
    };
    embassy_futures::join::join(usb.run(), services).await;
    reset_safe();
}

#[cortex_m_rt::exception]
unsafe fn HardFault(_: &cortex_m_rt::ExceptionFrame) -> ! {
    reset_safe()
}
#[cortex_m_rt::exception]
unsafe fn DefaultHandler(_: i16) -> ! {
    reset_safe()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    reset_safe()
}
