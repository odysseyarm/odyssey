//! `defmt` logger that sends frames to the host over a USB CDC-ACM interface.
//!
//! Used when the `rtt` feature is off. The panic handler polls the USB and log futures by hand so
//! the panic message can still reach the host before the device resets.

#[macro_use]
mod sus;
mod timer;

use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::Context;

use critical_section::RestoreState;
use defmt::{Encoder, Logger, unwrap};
use embassy_executor::{Spawner, task};
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::pipe::Pipe;
use embassy_usb::class::cdc_acm::device::{CdcAcmClass, Config as CdcAcmConfig, State};
use embassy_usb::{Builder, UsbDevice};
use static_cell::StaticCell;
use timer::Timer;

use crate::defmt_serial::timer::NOOP_WAKER;

type Driver = embassy_nrf::usb::Driver<'static, HardwareVbusDetect>;

/// Adds a CDC-ACM interface, runs the USB device and initializes the logger.
pub(crate) fn init(spawner: &mut Spawner, mut builder: Builder<'static, Driver>) {
    static STATE: StaticCell<State<'_>> = StaticCell::new();
    let state = STATE.init_with(State::new);

    let class = CdcAcmClass::new(&mut builder, state, CdcAcmConfig::new());
    let usb = builder.build();

    static USB_DEVICE: StaticCell<UsbDevice<'static, Driver>> = StaticCell::new();
    let usb = USB_DEVICE.init(usb);

    // SAFETY: each future is initialized once and then owned by one executor task.
    unsafe {
        USB_FUT.init(usb.run());
        spawner.spawn(unwrap!(usb_task()));
        LOG_FUT.init(log_loop(class));
        spawner.spawn(unwrap!(log_task()));
    }
}

static PIPE: Pipe<CriticalSectionRawMutex, 1024> = Pipe::new();
async fn log_loop(mut class: CdcAcmClass<'static, Driver>) -> ! {
    class.wait_connection().await;

    let mut buf = [0; 64];
    let (mut send, _recv, ctl) = class.split_with_control();
    while !send.dtr() {
        ctl.control_changed().await;
    }

    Timer::after_millis(50).await;

    loop {
        let mut n = PIPE.read(&mut buf).await;
        loop {
            while !send.dtr() {
                ctl.control_changed().await;
            }
            let _ = send.write_packet(&buf[..n]).await;
            if n == 0 {
                break;
            }
            n = match PIPE.try_read(&mut buf) {
                Ok(n) => n,
                Err(embassy_sync::pipe::TryReadError::Empty) => 0,
            };
        }
    }
}

#[task]
fn log_task() -> impl Future<Output = !> {
    // SAFETY: executor task owns LOG_FUT polling after init.
    unsafe { LOG_FUT.get().unwrap() }
}

#[task]
fn usb_task() -> impl Future<Output = !> {
    // SAFETY: executor task owns USB_FUT polling after init.
    unsafe { USB_FUT.get().unwrap() }
}

declare_static_future!(LOG_FUT = log_loop; _log_loop);
declare_static_future!(USB_FUT = UsbDevice::<'static, Driver>::run; _run_usb);

struct LoggerState {
    restore_state: UnsafeCell<RestoreState>,
    encoder: UnsafeCell<Encoder>,
}

impl LoggerState {
    const fn new() -> Self {
        Self {
            restore_state: UnsafeCell::new(RestoreState::invalid()),
            encoder: UnsafeCell::new(Encoder::new()),
        }
    }
}

// SAFETY: Logger callbacks serialize access with the critical section held by acquire.
unsafe impl Sync for LoggerState {}

static LOGGER_STATE: LoggerState = LoggerState::new();
#[defmt::global_logger]
struct SerialLogger;

// SAFETY: defmt calls acquire/release around each frame and only calls write within it.
unsafe impl Logger for SerialLogger {
    fn acquire() {
        // SAFETY: acquire serializes callbacks and initializes restore state before encoder access.
        unsafe {
            LOGGER_STATE
                .restore_state
                .get()
                .write(critical_section::acquire());
            (*LOGGER_STATE.encoder.get()).start_frame(push_log_bytes);
        }
    }

    unsafe fn flush() {}

    unsafe fn release() {
        // SAFETY: release matches acquire and closes frame before restoring interrupt state.
        unsafe {
            // Finish mutating the shared encoder before interrupts can log again.
            (*LOGGER_STATE.encoder.get()).end_frame(push_log_bytes);
            critical_section::release(*LOGGER_STATE.restore_state.get());
        }
    }

    unsafe fn write(bytes: &[u8]) {
        // SAFETY: defmt calls write only while acquire's critical section is held.
        unsafe {
            (*LOGGER_STATE.encoder.get()).write(bytes, push_log_bytes);
        }
    }
}

fn push_log_bytes(mut bytes: &[u8]) {
    loop {
        let Ok(n) = PIPE.try_write(bytes) else {
            return;
        };
        bytes = &bytes[n..];
        if bytes.is_empty() {
            break;
        }
    }
}

#[cfg(not(feature = "rtt"))]
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    static PANICKED: AtomicBool = AtomicBool::new(false);

    cortex_m::interrupt::disable();

    // A panic inside the logging below would recurse.
    if !PANICKED.load(Ordering::Relaxed) {
        PANICKED.store(true, Ordering::Relaxed);

        defmt::error!("{}", defmt::Display2Format(info));

        // Poll the USB and log futures by hand for about a second so the panic message
        // can reach the host, then fault into the reset handler as the trackers do.
        let mut cx = Context::from_waker(NOOP_WAKER);
        for _ in 0..2000 {
            // SAFETY: the panic handler is single-threaded with interrupts disabled, and the
            // initialized futures stay pinned.
            unsafe {
                match LOG_FUT.get() {
                    None => (),
                    Some(f) => _ = f.poll(&mut cx),
                }
                match USB_FUT.get() {
                    None => (),
                    Some(f) => _ = f.poll(&mut cx),
                }
                crate::USBD();
            }
            cortex_m::asm::delay(32_000);
        }
    }
    cortex_m::asm::udf()
}
