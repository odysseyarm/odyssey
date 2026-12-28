//! Startup phase reporting: the current boot phase, the phase a previous crash happened in and
//! the reset flags, served as a USB string descriptor and logged over RTT. Another descriptor has
//! the addresses of that crash.

use core::cell::Cell;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_usb::Builder;
use embassy_usb::driver::Driver;
use embassy_usb::types::StringIndex;
use odyssey_protocol::usb_diagnostics::{
    CRASH_INDEX, CRASH_PREFIX, PRODUCT_SERIAL_INDEX, STARTUP_INDEX, STARTUP_PREFIX, STARTUP_READY,
};
use static_cell::StaticCell;

use crate::crash_record::CrashRecord;

const PREVIOUS_LABEL: &str = ". Previous crash: ";
const RESET_LABEL: &str = ". Reset flags: 0x";
const TEXT_CAPACITY: usize = 124;
const _: () = assert!(2 + 2 * TEXT_CAPACITY <= 256);
static RESET_FLAGS: AtomicU32 = AtomicU32::new(0);
static CURRENT: AtomicU8 = AtomicU8::new(Phase::Board as u8);
static PREVIOUS_CRASH: Mutex<CriticalSectionRawMutex, Cell<Option<CrashRecord>>> =
    Mutex::new(Cell::new(None));

macro_rules! phases {
    ($($phase:ident = $id:literal => $label:literal),+ $(,)?) => {
        /// Startup milestones reported over USB and RTT.
        #[derive(Clone, Copy, Debug)]
        #[repr(u8)]
        pub enum Phase {
            $(#[doc = $label] $phase = $id,)+
        }

        const fn label(id: u8) -> Option<&'static str> {
            match id {
                $($id => Some($label),)+
                _ => None,
            }
        }

        const _: () = {
            let mut previous = 0;
            $(
                if $label.len() > previous {
                    previous = $label.len();
                }
            )+
            $(
                let ready = if $id == READY as u8 { STARTUP_READY.len() } else { 0 };
                assert!($id != u8::MAX);
                assert!($label.is_ascii());
                assert!(
                    STARTUP_PREFIX.len()
                        + PREVIOUS_LABEL.len()
                        + $label.len()
                        + ready
                        + previous
                        + RESET_LABEL.len()
                        + 8
                        <= TEXT_CAPACITY
                );
            )+
        };
    };
}

// Crash records retain these IDs across resets. Keep existing IDs when adding phases.
phases! {
    Board = 0 => "Initializing board",
    Settings = 1 => "Loading settings",
    Sensors = 2 => "Initializing sensors",
    NetCore = 3 => "Waiting for net core",
    NetCoreTimeout = 4 => "Net core timed out",
    NetCoreError = 5 => "Net-core handshake failed",
    Services = 6 => "Starting services",
    Tracking = 7 => "Tracker loop started",
    ImuError = 8 => "IMU initialization failed",
    TrackingError = 9 => "Tracking failed",
    SensorSettings = 10 => "Applying sensor settings",
    SettingsUnreadable = 11 => "Settings flash unreadable",
    SettingsInconsistent = 12 => "Settings records inconsistent",
    CameraError = 13 => "Camera initialization failed",
}

/// The phase of a unit that has started everything it needs to work.
const READY: Phase = Phase::Tracking;

impl Phase {
    /// Publishes the phase to USB, RTT, and the crash recorder.
    pub fn publish(self) {
        CURRENT.store(self as u8, Ordering::Relaxed);
        if let Some(status) = label(self as u8) {
            defmt::info!("Startup: {}", status);
        }
    }
}

pub(crate) fn current() -> u8 {
    CURRENT.load(Ordering::Relaxed)
}

pub(crate) fn record_previous_crash(record: CrashRecord) {
    PREVIOUS_CRASH.lock(|crash| crash.set(Some(record)));
}

struct Descriptor {
    product_serial: Option<&'static str>,
    text: heapless::String<TEXT_CAPACITY>,
}

pub(crate) fn record_reset_flags(flags: u32) {
    RESET_FLAGS.store(flags, Ordering::Relaxed);
}

impl embassy_usb::Handler for Descriptor {
    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        let crash = PREVIOUS_CRASH.lock(Cell::get);
        self.text.clear();
        match u8::from(index) {
            STARTUP_INDEX => {
                self.text.push_str(STARTUP_PREFIX).ok()?;
                let phase = current();
                self.text.push_str(label(phase)?).ok()?;
                if phase == READY as u8 {
                    self.text.push_str(STARTUP_READY).ok()?;
                }
                if let Some(phase) = crash.and_then(|crash| label(crash.startup_phase()?)) {
                    self.text.push_str(PREVIOUS_LABEL).ok()?;
                    self.text.push_str(phase).ok()?;
                }
                let flags = RESET_FLAGS.load(Ordering::Relaxed);
                write!(self.text, "{RESET_LABEL}{flags:08x}").ok()?;
            }
            PRODUCT_SERIAL_INDEX => return self.product_serial,
            CRASH_INDEX => write!(self.text, "{CRASH_PREFIX}{}", crash?).ok()?,
            _ => return None,
        }
        Some(self.text.as_str())
    }
}

/// Registers the descriptors. Call first in the board's USB builder callback, after the shared
/// builder has allocated firmware string index 4.
pub fn register<D: Driver<'static>>(
    builder: &mut Builder<'static, D>,
    product_serial: Option<&'static str>,
) {
    static DESCRIPTOR: StaticCell<Descriptor> = StaticCell::new();
    // A unit without a label serial keeps its index, so that the ones after it stay the same.
    for index in [STARTUP_INDEX, PRODUCT_SERIAL_INDEX, CRASH_INDEX] {
        assert_eq!(u8::from(builder.string()), index);
    }
    builder.handler(DESCRIPTOR.init(Descriptor {
        product_serial,
        text: heapless::String::new(),
    }));
}
