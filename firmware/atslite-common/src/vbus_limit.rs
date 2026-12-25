//! USB input current limit of the NPM1300, which decides how fast the battery charges over USB.

use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use npm1300_rs::NPM1300;
use npm1300_rs::sysreg::VbusInCurrentLimit;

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

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use core::convert::Infallible;

    use embassy_futures::select::select;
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
        let settle = async || {
            for _ in 0..8 {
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
}
