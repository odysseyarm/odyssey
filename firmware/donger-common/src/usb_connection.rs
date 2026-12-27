//! Whether a USB host is using the device, and waits for that to change.

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use defmt::info;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::waitqueue::MultiWakerRegistration;
use embassy_usb::types::StringIndex;

/// Tasks that wait without waking each other up. One task needs one place, however many waits it
/// has. With more tasks than places, all of them are woken and look again.
const WAITING_TASKS: usize = 4;

static USB: Connection = Connection::new();

/// Whether a USB host is talking to the device: it has configured the device
/// and the bus is not suspended. False until the device has been built
/// and a host has enumerated it.
pub fn is_active() -> bool {
    USB.status().active
}

/// Counts USB connections. It changes on each active-to-inactive USB boundary, including a reset
/// or suspend that completes before a task next looks.
pub fn generation() -> u32 {
    USB.status().generation
}

/// Waits on whether a USB host is using the device (see [`is_active`]).
#[derive(Clone, Copy, Debug)]
pub struct UsbConfigHandle(());

impl UsbConfigHandle {
    /// The current connection, see [`generation`].
    pub fn generation(&self) -> u32 {
        generation()
    }

    /// Waits for a connection boundary even if USB is already configured again.
    pub async fn wait_until_generation_changes(&self, generation: u32) {
        USB.wait_until(|status| status.generation != generation)
            .await;
    }

    /// Returns once a host has configured the device and the bus is awake,
    /// immediately if that is already the case.
    pub async fn wait_until_active(&self) {
        USB.wait_until(|status| status.active).await;
    }

    /// Returns as soon as the device is unplugged, reset, deconfigured or
    /// suspended, immediately if it already is. It doesn't miss a connection that ends while the
    /// task is busy, even if the next one is up by then.
    pub async fn wait_until_inactive(&self) {
        let start = generation();
        USB.wait_until(|status| !status.active || status.generation != start)
            .await;
    }
}

/// Keeps the connection state up to date for the one USB device of the chip, and answers for the
/// string descriptor with the firmware version.
#[derive(Debug)]
pub struct ConnectionHandler {
    configured: bool,
    suspended: bool,
    firmware_version_index: StringIndex,
    firmware_version_string: &'static str,
}

impl ConnectionHandler {
    /// Also returns the handle that waits for what this handler sees.
    pub fn new(
        firmware_version_index: StringIndex,
        firmware_version_string: &'static str,
    ) -> (Self, UsbConfigHandle) {
        let handler = Self {
            configured: false,
            suspended: false,
            firmware_version_index,
            firmware_version_string,
        };
        (handler, UsbConfigHandle(()))
    }

    fn publish(&self) {
        USB.set_active(self.configured && !self.suspended);
    }
}

// embassy-usb reports `configured(false)` only for SET_CONFIGURATION 0. A bus
// reset and VBUS removal (unplug) arrive as `reset()` and `enabled(false)`, so
// those clear the state too.
impl embassy_usb::Handler for ConnectionHandler {
    fn enabled(&mut self, enabled: bool) {
        if !enabled {
            info!("USB disabled");
            self.configured = false;
            self.suspended = false;
            self.publish();
        }
    }

    fn reset(&mut self) {
        info!("USB bus reset");
        self.configured = false;
        self.suspended = false;
        self.publish();
    }

    fn configured(&mut self, configured: bool) {
        info!("USB configured event: {}", configured);
        self.configured = configured;
        self.publish();
    }

    fn suspended(&mut self, suspended: bool) {
        info!("USB suspended: {}", suspended);
        self.suspended = suspended;
        self.publish();
    }

    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        (index == self.firmware_version_index).then_some(self.firmware_version_string)
    }
}

/// The generation is part of the state, so a reset followed by reconfiguration cannot disappear
/// between polls. Generations identify connection boundaries, not host sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    active: bool,
    generation: u32,
}

struct Connection(Mutex<CriticalSectionRawMutex, RefCell<State>>);

struct State {
    status: Status,
    waiting: MultiWakerRegistration<WAITING_TASKS>,
}

impl Connection {
    const fn new() -> Self {
        Self(Mutex::new(RefCell::new(State {
            status: Status {
                active: false,
                generation: 0,
            },
            waiting: MultiWakerRegistration::new(),
        })))
    }

    fn status(&self) -> Status {
        self.0.lock(|state| state.borrow().status)
    }

    fn set_active(&self, active: bool) {
        self.0.lock(|state| {
            let mut state = state.borrow_mut();
            if state.status.active == active {
                return;
            }
            if !active {
                state.status.generation = state.status.generation.wrapping_add(1);
            }
            state.status.active = active;
            state.waiting.wake();
        });
    }

    async fn wait_until(&self, reached: impl Fn(Status) -> bool) {
        poll_fn(|cx| {
            self.0.lock(|state| {
                let mut state = state.borrow_mut();
                if reached(state.status) {
                    return Poll::Ready(());
                }
                state.waiting.register(cx.waker());
                Poll::Pending
            })
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use core::pin::pin;
    use core::task::Context;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::Wake;

    use super::*;

    #[test]
    fn brief_disconnect_remains_observable_after_reconfiguration() {
        let usb = Connection::new();
        usb.set_active(true);
        let original = usb.status();
        usb.set_active(false);
        usb.set_active(true);
        assert!(usb.status().active);
        assert_eq!(usb.status().generation, original.generation + 1);
    }

    #[test]
    fn duplicate_events_do_not_invalidate_the_connection() {
        let usb = Connection::new();
        usb.set_active(true);
        let original = usb.status();
        usb.set_active(true);
        assert_eq!(usb.status(), original);
        usb.set_active(false);
        let disconnected = usb.status();
        usb.set_active(false);
        assert_eq!(usb.status(), disconnected);
    }

    #[test]
    fn the_generation_wraps_without_panicking() {
        let usb = Connection::new();
        usb.0.lock(|state| {
            state.borrow_mut().status = Status {
                active: true,
                generation: u32::MAX,
            };
        });
        usb.set_active(false);
        assert_eq!(
            usb.status(),
            Status {
                active: false,
                generation: 0
            }
        );
    }

    #[derive(Default)]
    struct Woken(AtomicBool);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn any_number_of_tasks_can_wait() {
        let usb = Connection::new();
        let tasks: Vec<_> = (0..3 * WAITING_TASKS)
            .map(|_| Arc::new(Woken::default()))
            .collect();
        let mut waits: Vec<_> = tasks
            .iter()
            .map(|_| Box::pin(usb.wait_until(|status| status.active)))
            .collect();
        for (task, wait) in tasks.iter().zip(&mut waits) {
            let waker = task.clone().into();
            assert!(
                wait.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
        }
        usb.set_active(true);
        for (task, wait) in tasks.iter().zip(&mut waits) {
            assert!(task.0.load(Ordering::Relaxed));
            let waker = task.clone().into();
            assert!(
                wait.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_ready()
            );
        }
    }

    #[test]
    fn a_wait_sees_only_its_condition() {
        let usb = Connection::new();
        let task = Arc::new(Woken::default());
        let waker = task.clone().into();
        let mut cx = Context::from_waker(&waker);
        let mut next = pin!(usb.wait_until(|status| status.generation != 0));
        assert!(next.as_mut().poll(&mut cx).is_pending());
        usb.set_active(true);
        assert!(next.as_mut().poll(&mut cx).is_pending());
        usb.set_active(false);
        usb.set_active(true);
        assert!(next.as_mut().poll(&mut cx).is_ready());
    }
}
