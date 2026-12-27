//! USB input current limit of the NPM1300, which decides how fast the battery charges over USB.

use core::convert::Infallible;

use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use npm1300_rs::mainreg::{Vbusin0EventMask, Vbusin1EventMask};
use npm1300_rs::sysreg::{VbusInCcCmp, VbusInCurrentLimit};
use npm1300_rs::{NPM1300, NPM1300Error};

/// Allows 500 mA from VBUS each time a USB host configures the device.
///
/// Once is not enough: the PMIC goes back to 100 mA when the cable is unplugged and plugged
/// back in. `connected` and `disconnected` wait for the USB device to be in that state.
pub async fn raise_for_each_connection<I2c, Delay>(
    pmic: &Mutex<NoopRawMutex, NPM1300<I2c, Delay>>,
    connected: impl AsyncFn(),
    disconnected: impl AsyncFn(),
) -> !
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    loop {
        connected().await;
        let raised = pmic
            .lock()
            .await
            .set_vbus_in_current_limit(VbusInCurrentLimit::MA500)
            .await;
        match raised {
            Ok(()) => defmt::info!("USB configured, PMIC current limit set to 500mA"),
            Err(error) => defmt::error!(
                "USB configured, but the PMIC current limit was not raised: {:?}",
                defmt::Debug2Format(&error)
            ),
        }
        disconnected().await;
    }
}

/// Allows 500 mA from each charger that offers more, and reports when VBUS goes away.
///
/// `event` waits for the PMIC's interrupt line, which is high while an event is set.
///
/// # Errors
///
/// Returns an error when the PMIC can't be reached.
pub async fn follow_vbus<I2c, Delay>(
    pmic: &Mutex<NoopRawMutex, NPM1300<I2c, Delay>>,
    mut event: impl AsyncFnMut(),
) -> Result<Infallible, NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    loop {
        // Also before the first event, because the PMIC keeps running while the processor
        // resets. A charger that was there before raises no event.
        raise_for_charger(pmic).await?;
        event().await;
        // nPM1300 events stay latched across an nRF reset and until written to clear. A
        // VBUS_REMOVED left over from an earlier unplug holds the IRQ line high once VBUS is
        // back, so clear it before reading the status instead of only when VBUS is absent.
        let present = {
            let mut pmic = pmic.lock().await;
            pmic.clear_vbusin0_event_mask(Vbusin0EventMask::VBUS_REMOVED)
                .await?;
            pmic.get_vbus_in_status().await?.is_vbus_in_present
        };
        if !present {
            defmt::debug!("VBUS removed");
            crate::power::notify_vbus_removed();
        }
    }
}

async fn raise_for_charger<I2c, Delay>(
    pmic: &Mutex<NoopRawMutex, NPM1300<I2c, Delay>>,
) -> Result<(), NPM1300Error<I2c::Error>>
where
    I2c: embedded_hal_async::i2c::I2c,
    Delay: embedded_hal_async::delay::DelayNs,
{
    let mut pmic = pmic.lock().await;
    pmic.clear_vbusin1_event_mask(
        Vbusin1EventMask::CC1_STATE_CHANGE | Vbusin1EventMask::CC2_STATE_CHANGE,
    )
    .await?;
    let status = pmic.get_vbus_cc_status().await?;
    if [status.vbusin_cc1_status, status.vbusin_cc2_status]
        .iter()
        .any(|cc| {
            matches!(
                cc,
                VbusInCcCmp::MA1500HighPower | VbusInCcCmp::MA3000HighPower
            )
        })
    {
        defmt::debug!("High-power CC detected -> raising limit");
        pmic.set_vbus_in_current_limit(VbusInCurrentLimit::MA500)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use embassy_futures::select::{Either, select};
    use embassy_futures::{block_on, yield_now};
    use embedded_hal_async::delay::DelayNs;
    use embedded_hal_async::i2c::{ErrorType, I2c, Operation};

    use super::*;

    const DEFAULT: u8 = VbusInCurrentLimit::MA100 as u8;
    const RAISED: u8 = VbusInCurrentLimit::MA500 as u8;

    /// The two registers behind the limit: the selected value applies once the task register
    /// is written.
    struct Bus<'a> {
        selected: u8,
        in_force: &'a Cell<u8>,
    }

    impl ErrorType for Bus<'_> {
        type Error = Infallible;
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the fake bus answers at once"
    )]
    impl I2c for Bus<'_> {
        async fn transaction(
            &mut self,
            _address: u8,
            operations: &mut [Operation<'_>],
        ) -> Result<(), Infallible> {
            for operation in operations {
                match operation {
                    Operation::Write([0x02, 0x01, limit]) => self.selected = *limit,
                    Operation::Write([0x02, 0x00, 1]) => self.in_force.set(self.selected),
                    _ => panic!("unexpected PMIC access"),
                }
            }
            Ok(())
        }
    }

    struct NoDelay;

    impl DelayNs for NoDelay {
        async fn delay_ns(&mut self, _ns: u32) {}
    }

    #[test]
    fn the_limit_is_raised_after_every_replug() {
        let in_force = Cell::new(DEFAULT);
        let active = Cell::new(false);
        let bus = Bus {
            selected: DEFAULT,
            in_force: &in_force,
        };
        let pmic = Mutex::new(NPM1300::new(bus, NoDelay));

        let usb = async |wanted: bool| {
            while active.get() != wanted {
                yield_now().await;
            }
        };
        let host = async {
            for connection in 0..3 {
                settle().await;
                assert_eq!(
                    in_force.get(),
                    DEFAULT,
                    "raised before a host configured it"
                );
                active.set(true);
                settle().await;
                assert_eq!(in_force.get(), RAISED, "connection {connection}");
                active.set(false);
                settle().await;
                in_force.set(DEFAULT);
            }
        };
        block_on(select(
            raise_for_each_connection(&pmic, || usb(true), || usb(false)),
            host,
        ));
    }

    /// The parts of the PMIC that [`follow_vbus`] uses.
    #[derive(Default)]
    struct Pmic {
        present: Cell<bool>,
        removed: Cell<bool>,
        cc_changed: Cell<bool>,
        /// What the charger offers on the first CC line.
        offer: Cell<u8>,
        limit: Cell<u8>,
        accesses: Cell<u32>,
    }

    impl Pmic {
        fn plug(&self, offer: u8) {
            self.present.set(true);
            self.offer.set(offer);
            self.cc_changed.set(true);
        }

        fn unplug(&self) {
            self.present.set(false);
            self.offer.set(0);
            self.removed.set(true);
            self.cc_changed.set(true);
            self.limit.set(DEFAULT);
        }
    }

    impl ErrorType for &Pmic {
        type Error = Infallible;
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "the fake bus answers at once"
    )]
    impl I2c for &Pmic {
        async fn transaction(
            &mut self,
            _address: u8,
            operations: &mut [Operation<'_>],
        ) -> Result<(), Infallible> {
            self.accesses.set(self.accesses.get() + 1);
            match operations {
                [Operation::Write([0x00, 0x17, _])] => self.removed.set(false),
                [Operation::Write([0x00, 0x1b, _])] => self.cc_changed.set(false),
                [Operation::Write([0x02, 0x01, limit])] => self.limit.set(*limit),
                [Operation::Write([0x02, 0x00, 1])] => {}
                [Operation::Write([0x02, 0x05]), Operation::Read(status)] => {
                    status[0] = self.offer.get();
                }
                [Operation::Write([0x02, 0x07]), Operation::Read(status)] => {
                    status[0] = u8::from(self.present.get());
                }
                _ => panic!("unexpected PMIC access: {operations:x?}"),
            }
            Ok(())
        }
    }

    async fn settle() {
        for _ in 0..8 {
            yield_now().await;
        }
    }

    fn follow(state: &Pmic, script: impl Future<Output = ()>) {
        let pmic = Mutex::new(NPM1300::new(state, NoDelay));
        let event = async || {
            while !state.removed.get() && !state.cc_changed.get() {
                yield_now().await;
            }
        };
        let ended = block_on(select(follow_vbus(&pmic, event), script));
        assert!(matches!(ended, Either::Second(())));
    }

    #[test]
    fn a_charger_from_before_a_reset_raises_the_limit() {
        let state = Pmic::default();
        state.plug(3);
        state.cc_changed.set(false);
        state.limit.set(DEFAULT);
        follow(&state, async {
            settle().await;
            assert_eq!(state.limit.get(), RAISED);
            for (offer, limit) in [(1, DEFAULT), (2, RAISED)] {
                state.unplug();
                settle().await;
                assert_eq!(state.limit.get(), DEFAULT);
                state.plug(offer);
                settle().await;
                assert_eq!(state.limit.get(), limit, "offer {offer}");
            }
        });
    }

    #[test]
    fn a_removal_that_is_over_does_not_keep_the_task_busy() {
        let state = Pmic::default();
        state.plug(1);
        state.removed.set(true);
        follow(&state, async {
            settle().await;
            let accesses = state.accesses.get();
            settle().await;
            assert_eq!(state.accesses.get(), accesses);
        });
    }
}
