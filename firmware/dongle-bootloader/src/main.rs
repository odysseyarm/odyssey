//! Bootloader stage for the dongle: boots the single application slot or serves USB DFU.
//!
//! It enters DFU when GPREGRET2 holds a DFU request (from the application or after repeated
//! crashes), when the slot holds no valid image or a trial has used all its attempts, or when
//! the stage state cannot be read or updated. The watchdog it starts runs under every image.

#![no_std]
#![no_main]
#![expect(
    unsafe_code,
    reason = "Cortex-M application handoff requires raw register and vector access"
)]

mod app_writer;

use better_boot::single_slot::{self, Decision, State, Word};
use better_dfu::consts::DfuAttributes;
use better_dfu::{Control, ResetDeferred, usb_dfu};
use cortex_m_rt::entry;
use embassy_nrf::nvmc::Nvmc;
use embassy_nrf::usb::Driver;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::wdt::{
    Config as WatchdogConfig, HaltConfig, SleepConfig, Watchdog, WatchdogHandle,
};
use embassy_usb::{Builder, msos};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use static_cell::StaticCell;

use crate::app_writer::AppWriter;

include!(concat!(env!("OUT_DIR"), "/layout.rs"));

const VERSION: [u32; 3] = odyssey_version::parse_cargo_version(env!("CARGO_PKG_VERSION"));
const VID: u16 = 0x1915;
const PID: u16 = 0x5222;
const DEVICE_INTERFACE_GUIDS: &[&str] = &["{B0714FF4-0D68-4222-A73A-7CE3B8B9A601}"];

#[used]
#[unsafe(link_section = ".bootloader_info")]
static BOOTLOADER_INFO: bootloader_info::BootloaderInfo =
    bootloader_info::BootloaderInfo::new(env!("ODYSSEY_COMPONENT_VERSION"));

embassy_nrf::bind_interrupts!(struct Irqs {
    USBD => embassy_nrf::usb::InterruptHandler<embassy_nrf::peripherals::USBD>;
    CLOCK_POWER => embassy_nrf::usb::vbus_detect::InterruptHandler;
});

#[entry]
fn main() -> ! {
    // The application's MPSL owns the clocks, so nothing may start them before the jump:
    // the decision uses stolen NVMC and WDT, and the HAL only starts when DFU runs.
    // SAFETY: Nothing else holds peripherals yet; `init` below hands out the only later set.
    let early = unsafe { embassy_nrf::Peripherals::steal() };
    let gpregret2 = embassy_nrf::pac::POWER.gpregret2();
    let requested_dfu = single_slot::requests_dfu(gpregret2.read().gpregret());
    let mut flash = Nvmc::new(early.NVMC);
    let mut state = State::default();
    let mut decision = if requested_dfu {
        gpregret2.write(|w| w.set_gpregret(0));
        Decision::Dfu
    } else if flash.read(STATE_START, state.bytes_mut()).is_ok() {
        state.decision(valid_vectors(APP_START, APP_END, RAM_START, RAM_END))
    } else {
        Decision::Dfu
    };
    if let Decision::Trial { attempt_offset } = decision
        && flash
            .write(STATE_START + attempt_offset, Word::new(0).bytes())
            .is_err()
    {
        decision = Decision::Dfu;
    }
    // Runs under every image, so a hung application resets as the trackers do.
    let config = WatchdogConfig::try_new(&early.WDT).unwrap_or_else(watchdog_config);
    let watchdog = start_watchdog(early.WDT, config);
    if decision != Decision::Dfu {
        // SAFETY: Both application vectors lie in the shared map.
        unsafe { jump_to_app() }
    }

    drop(flash);
    let mut config = embassy_nrf::config::Config::default();
    // USB needs the crystal. The internal oscillator is outside its frequency tolerance.
    config.hfclk_source = embassy_nrf::config::HfclkSource::ExternalXtal;
    let p = embassy_nrf::init(config);
    run_dfu(Nvmc::new(p.NVMC), p.USBD, watchdog)
}

fn watchdog_config() -> WatchdogConfig {
    let mut config = WatchdogConfig::default();
    config.timeout_ticks = single_slot::WATCHDOG_TICKS;
    config.action_during_sleep = SleepConfig::Run;
    // A probe halted on a fault keeps its backtrace.
    config.action_during_debug_halt = HaltConfig::Pause;
    config
}

fn start_watchdog(
    wdt: embassy_nrf::Peri<'static, embassy_nrf::peripherals::WDT>,
    config: WatchdogConfig,
) -> WatchdogHandle {
    match Watchdog::try_new::<_, 1>(wdt, config) {
        Ok((_, [handle])) => handle,
        Err(_) => cortex_m::peripheral::SCB::sys_reset(),
    }
}

async fn feed_watchdog(mut handle: WatchdogHandle) -> ! {
    loop {
        embassy_time::Timer::after(embassy_time::Duration::from_secs(1)).await;
        handle.feed();
    }
}

fn run_dfu(
    flash: Nvmc<'static>,
    usbd: embassy_nrf::Peri<'static, embassy_nrf::peripherals::USBD>,
    watchdog: WatchdogHandle,
) -> ! {
    let serial = usb_serial();
    let mut config = embassy_usb::Config::new(VID, PID);
    config.manufacturer = Some("Odyssey Arm");
    config.product = Some("Odyssey Dongle USB DFU");
    config.serial_number = Some(serial);
    config.device_release = odyssey_version::firmware_bcd_device(VERSION[0]);
    config.max_packet_size_0 = 64;

    let driver = Driver::new(usbd, Irqs, HardwareVbusDetect::new(Irqs));
    let mut config_descriptor = [0; 256];
    let mut bos_descriptor = [0; 256];
    let mut msos_descriptor = [0; 512];
    let mut control_buffer = [0; 4096];
    let mut state = Control::<_, _, 4096>::new_single_bank(
        AppWriter(flash),
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
        ResetDeferred,
        (APP_END - APP_START) as usize,
        AppWriter::COMPONENT,
    );
    state.set_firmware_version(env!("ODYSSEY_COMPONENT_VERSION"));
    let mut builder = Builder::new(
        driver,
        config,
        &mut config_descriptor,
        &mut bos_descriptor,
        &mut msos_descriptor,
        &mut control_buffer,
    );
    builder.msos_descriptor(msos::windows_version::WIN8_1, 2);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
    ));
    usb_dfu::<_, _, _, 4096>(&mut builder, &mut state, |func| {
        func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
        func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
            "DeviceInterfaceGUIDs",
            msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
        ));
    });
    let mut usb = builder.build();
    embassy_futures::block_on(embassy_futures::join::join(
        embassy_futures::join::join(usb.run(), better_dfu::run_reset()),
        feed_watchdog(watchdog),
    ))
    .1
}

fn usb_serial() -> &'static str {
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let low = embassy_nrf::pac::FICR.deviceid(0).read().to_le_bytes();
    let high = embassy_nrf::pac::FICR.deviceid(1).read().to_le_bytes();
    let bytes = [
        low[0], low[1], low[2], low[3], high[0], high[1], high[2], high[3],
    ];
    let output = SERIAL.init([0; 16]);
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for (i, byte) in bytes.into_iter().enumerate() {
        output[i * 2] = HEX[(byte >> 4) as usize];
        output[i * 2 + 1] = HEX[(byte & 0x0f) as usize];
    }
    // SAFETY: output contains only ASCII hexadecimal bytes.
    unsafe { core::str::from_utf8_unchecked(output) }
}

fn valid_vectors(active_start: u32, active_end: u32, ram_start: u32, ram_end: u32) -> bool {
    // SAFETY: linker-derived active range is inside nRF52840 flash and is 4-byte aligned.
    let sp = unsafe { (active_start as *const u32).read_volatile() };
    // SAFETY: reset vector follows initial stack pointer in Cortex-M vector table.
    let reset = unsafe { ((active_start + 4) as *const u32).read_volatile() };
    sp >= ram_start && sp <= ram_end && sp.is_multiple_of(8) && reset & 1 == 1 && {
        let address = reset & !1;
        address >= active_start && address < active_end
    }
}

// The reset handler points VTOR at this image (`set-vtor`), so the MBR never forwards
// interrupts here and the handoff only has to install the application's table.
unsafe fn jump_to_app() -> ! {
    cortex_m::interrupt::disable();
    // SAFETY: bootloader owns core peripherals; interrupts remain masked until all sources clear.
    let mut p = unsafe { cortex_m::Peripherals::steal() };
    p.SYST.disable_counter();
    p.SYST.disable_interrupt();
    for register in p.NVIC.icer.iter().take(2) {
        // SAFETY: bootloader owns NVIC; masking every external IRQ prevents stale handlers.
        unsafe { register.write(u32::MAX) };
    }
    for register in p.NVIC.icpr.iter().take(2) {
        // SAFETY: bootloader owns NVIC; clearing pending IRQs precedes application handoff.
        unsafe { register.write(u32::MAX) };
    }
    // SAFETY: active start is an aligned vector table validated before this call.
    unsafe { p.SCB.vtor.write(APP_START) };
    cortex_m::peripheral::SCB::clear_pendst();
    cortex_m::peripheral::SCB::clear_pendsv();
    cortex_m::asm::dsb();
    cortex_m::asm::isb();
    // SAFETY: all interrupt sources are disabled and pending IRQs cleared with app VTOR installed.
    unsafe { cortex_m::interrupt::enable() };
    // SAFETY: stack and Thumb reset vectors point inside validated RAM and active flash.
    unsafe { cortex_m::asm::bootload(APP_START as *const u32) }
}

#[cortex_m_rt::exception]
unsafe fn HardFault(_: &cortex_m_rt::ExceptionFrame) -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

#[cortex_m_rt::exception]
unsafe fn DefaultHandler(_: i16) -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}
