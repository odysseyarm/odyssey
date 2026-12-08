#![no_std]
#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
mod fmt;

/// Since: Odyssey Desktop 0.6.0.
pub mod consts;

/// Since: Odyssey Desktop 0.6.0.
#[cfg(feature = "dfu")]
pub mod dfu;
/// Since: Odyssey Desktop 0.6.0.
#[cfg(all(feature = "dfu", not(feature = "application")))]
pub use self::dfu::*;

/// Since: Odyssey Desktop 0.6.0.
#[cfg(feature = "application")]
pub mod application;
/// Since: Odyssey Desktop 0.6.0.
#[cfg(all(feature = "application", not(feature = "dfu")))]
pub use self::application::*;

/// Schedules a system reset after DETACH or manifestation.
///
/// Implementations must let the USB status stage run before resetting.
/// `ResetDeferred` provides this on Cortex-M when `run_reset` runs alongside USB.
///
/// Since: Odyssey Desktop 0.6.0.
pub trait Reset {
    /// Reset the device.
    ///
    /// Since: Odyssey Desktop 0.6.0.
    fn sys_reset(&self);
}

/// Reset immediately.
///
/// Since: Odyssey Desktop 0.6.0.
#[cfg(feature = "esp32c3-hal")]
pub struct ResetImmediate;

#[cfg(feature = "esp32c3-hal")]
impl Reset for ResetImmediate {
    fn sys_reset(&self) {
        esp32c3_hal::reset::software_reset();
        loop {}
    }
}

/// Milliseconds between a reset request and the reset.
///
/// Nordic USBD raises no event when the host acknowledges a status stage, so
/// the reset waits a fixed time: twice the 50 ms that USB 2.0 section 9.2.6.4
/// allows a device to complete a request without a data stage.
pub const USB_STATUS_GRACE_MS: u32 = 100;

/// Requests a reset without blocking the USB control handler.
///
/// Run [`run_reset`] concurrently with the USB device.
#[cfg(any(feature = "cortex-m", test))]
#[derive(Debug)]
pub struct ResetDeferred;

#[cfg(any(feature = "cortex-m", test))]
static RESET_REQUEST: embassy_sync::signal::Signal<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    (),
> = embassy_sync::signal::Signal::new();

#[cfg(any(feature = "cortex-m", test))]
impl Reset for ResetDeferred {
    fn sys_reset(&self) {
        RESET_REQUEST.signal(());
    }
}

/// Resets [`USB_STATUS_GRACE_MS`] after a [`ResetDeferred`] request.
///
/// Run this concurrently with the USB device so the status stage of the
/// requesting transfer goes out during the wait. The wait does not prove host
/// acknowledgement.
#[cfg(feature = "cortex-m")]
pub async fn run_reset() -> ! {
    wait_for_reset().await;
    cortex_m::peripheral::SCB::sys_reset()
}

#[cfg(any(feature = "cortex-m", test))]
async fn wait_for_reset() {
    RESET_REQUEST.wait().await;
    embassy_time::Timer::after_millis(u64::from(USB_STATUS_GRACE_MS)).await;
}

#[cfg(test)]
mod tests {
    use critical_section as _;

    #[test]
    fn reset_request_leaves_time_for_usb_status() {
        use core::future::Future as _;
        use core::task::{Context, Poll, Waker};

        use embassy_time::{Duration, Instant};

        use super::{Reset as _, ResetDeferred, USB_STATUS_GRACE_MS, wait_for_reset};

        let mut wait = core::pin::pin!(wait_for_reset());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(wait.as_mut().poll(&mut cx), Poll::Pending));
        ResetDeferred.sys_reset();
        let requested = Instant::now();
        assert!(matches!(wait.as_mut().poll(&mut cx), Poll::Pending));
        embassy_futures::block_on(wait);
        assert!(requested.elapsed() >= Duration::from_millis(u64::from(USB_STATUS_GRACE_MS)));
    }
}
