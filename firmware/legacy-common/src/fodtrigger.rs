//! Frame-of-detection (FOD) trigger for the two PAJ7025 sensors: a timer raises both FOD pins
//! once per period through PPI and GPIOTE, and lowers them after the hold time.
//!
//! The board's handler of the timer's interrupt calls [`on_interrupt`] once per period, which
//! [`FodTrigger::wait_frame`] waits for.

use core::marker::PhantomData;

use embassy_nrf::Peri;
use embassy_nrf::gpio::{Level, OutputDrive};
use embassy_nrf::gpiote::{self, OutputChannel, OutputChannelPolarity};
use embassy_nrf::interrupt::typelevel::Interrupt;
use embassy_nrf::ppi::{self, Ppi};
use embassy_nrf::timer::{self, Instance, Timer};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};

/// Compare channel that lowers the pins.
const HOLD: usize = 0;
/// Compare channel that raises the pins, starts the next period and interrupts.
const TICK: usize = 1;

/// Carries the time of the trigger.
static FOD_TICK_SIG: Signal<CriticalSectionRawMutex, Instant> = Signal::new();

/// Handles the interrupt of the timer that a [`FodTrigger`] runs on.
pub fn on_interrupt(timer: embassy_nrf::pac::timer::Timer) {
    timer.events_compare(TICK).write_value(0);
    FOD_TICK_SIG.signal(Instant::now());
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct FodTrigger<'d, T: Instance> {
    timer: Timer<'d>,
    ppi_set: Ppi<'d, 1, 2>,
    ppi_clr: Ppi<'d, 1, 2>,
    _nf_ch: OutputChannel<'d>,
    _wf_ch: OutputChannel<'d>,
    period: Duration,
    running: bool,
    _t: PhantomData<T>,
}

impl<'d, T: Instance> FodTrigger<'d, T> {
    #[expect(
        clippy::too_many_arguments,
        reason = "Constructor takes each pin and timer resource needed by hardware"
    )]
    pub fn new<C1: gpiote::Channel, C2: gpiote::Channel>(
        nf: Peri<'d, impl gpiote::GpiotePin>,
        wf: Peri<'d, impl gpiote::GpiotePin>,
        gpiote_nf_ch: Peri<'d, C1>,
        gpiote_wf_ch: Peri<'d, C2>,

        timer_peri: Peri<'d, T>,
        ppi_set_ch: Peri<'d, impl ppi::ConfigurableChannel>,
        ppi_clr_ch: Peri<'d, impl ppi::ConfigurableChannel>,

        freq: timer::Frequency,
        timer_interval_ms: u32,
        fod_hold_us: u32,
    ) -> Self {
        let nf_ch = OutputChannel::new(
            gpiote_nf_ch,
            nf,
            Level::Low,
            OutputDrive::Standard,
            OutputChannelPolarity::Set,
        );
        let wf_ch = OutputChannel::new(
            gpiote_wf_ch,
            wf,
            Level::Low,
            OutputDrive::Standard,
            OutputChannelPolarity::Set,
        );

        let mut timer = Timer::new(timer_peri);
        timer.set_frequency(freq);

        let regs = timer.regs();
        regs.events_compare(TICK).write_value(0);
        regs.intenset().write(|w| w.set_compare(TICK, true));

        let hold = timer.cc(HOLD);
        let tick = timer.cc(TICK);

        let period_us = timer_interval_ms * 1000;
        hold.write(fod_hold_us);
        tick.write(period_us);
        tick.short_compare_clear();

        let ppi_set = Ppi::new_one_to_two(
            ppi_set_ch,
            tick.event_compare(),
            nf_ch.task_set(),
            wf_ch.task_set(),
        );
        let ppi_clr = Ppi::new_one_to_two(
            ppi_clr_ch,
            hold.event_compare(),
            nf_ch.task_clr(),
            wf_ch.task_clr(),
        );

        Self {
            timer,
            ppi_set,
            ppi_clr,
            _nf_ch: nf_ch,
            _wf_ch: wf_ch,
            period: Duration::from_micros(u64::from(period_us)),
            running: false,
            _t: PhantomData,
        }
    }

    /// Waits until a frame can be read, and returns when its exposure started.
    ///
    /// A sensor starts its exposure within 200 ns of the trigger, and holds the frame ready at
    /// the next trigger (PAJ7025R2 datasheet, figure 29).
    pub async fn wait_frame(&self) -> Instant {
        FOD_TICK_SIG.wait().await - self.period
    }

    pub fn start(&mut self) {
        if self.running {
            return;
        }
        self.timer.cc(HOLD).clear_events();
        self.timer.cc(TICK).clear_events();

        self.ppi_set.enable();
        self.ppi_clr.enable();

        // SAFETY: constructor binds T's interrupt handler before start enables its interrupt.
        unsafe {
            T::Interrupt::enable();
        }

        self.timer.clear();
        self.timer.start();
        self.running = true;
    }

    pub fn stop(&mut self) {
        if !self.running {
            return;
        }
        self.timer.stop();
        self.ppi_set.disable();
        self.ppi_clr.disable();
        T::Interrupt::disable();
        self.running = false;
    }
}

impl<T: Instance> Drop for FodTrigger<'_, T> {
    fn drop(&mut self) {
        self.stop();
    }
}
