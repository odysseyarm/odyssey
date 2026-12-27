//! The shot delay of each tracker while the hub runs, in milliseconds. Apps read it from here and
//! apply it. The device tasks don't need it.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::watch;

/// Delays by device UUID. Cloning shares them.
#[derive(Clone, Default)]
pub(crate) struct ShotDelays(Arc<Mutex<HashMap<[u8; 6], watch::Sender<u16>>>>);

impl ShotDelays {
    pub(crate) fn new(saved: HashMap<[u8; 6], u16>) -> Self {
        let delays = saved
            .into_iter()
            .map(|(uuid, ms)| (uuid, watch::Sender::new(ms)));
        Self(Arc::new(Mutex::new(delays.collect())))
    }

    /// `None` until the tracker has a saved delay, or someone sets or watches it.
    pub(super) fn get(&self, uuid: [u8; 6]) -> Option<u16> {
        self.0.lock().get(&uuid).map(|delay| *delay.borrow())
    }

    pub(super) fn set(&self, uuid: [u8; 6], ms: u16) {
        self.0.lock().entry(uuid).or_default().send_replace(ms);
    }

    /// Watches the tracker's delay, which starts as `default` if it has none.
    pub(super) fn subscribe(&self, uuid: [u8; 6], default: u16) -> watch::Receiver<u16> {
        self.0
            .lock()
            .entry(uuid)
            .or_insert_with(|| watch::Sender::new(default))
            .subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delay_set_between_subscribers_is_kept() {
        let delays = ShotDelays::default();
        let uuid = [1; 6];
        delays.set(uuid, 10);
        let subscription = delays.subscribe(uuid, 0);
        assert_eq!(*subscription.borrow(), 10);
        drop(subscription);

        delays.set(uuid, 20);
        assert_eq!(*delays.subscribe(uuid, 0).borrow(), 20);
        assert_eq!(delays.get(uuid), Some(20));
    }
}
