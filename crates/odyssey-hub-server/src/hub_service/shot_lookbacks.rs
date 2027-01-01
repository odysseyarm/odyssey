//! The shot lookback of each tracker while the hub runs, in milliseconds. Apps read it from here
//! and apply it. The device tasks don't need it.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::watch;

/// Lookbacks by device UUID. Cloning shares them.
#[derive(Clone, Default)]
pub(crate) struct ShotLookbacks(Arc<Mutex<HashMap<[u8; 6], watch::Sender<u16>>>>);

impl ShotLookbacks {
    pub(crate) fn new(saved: HashMap<[u8; 6], u16>) -> Self {
        let lookbacks = saved
            .into_iter()
            .map(|(uuid, ms)| (uuid, watch::Sender::new(ms)));
        Self(Arc::new(Mutex::new(lookbacks.collect())))
    }

    /// `None` until the tracker has a saved lookback, or someone sets or watches it.
    pub(super) fn get(&self, uuid: [u8; 6]) -> Option<u16> {
        self.0.lock().get(&uuid).map(|lookback| *lookback.borrow())
    }

    pub(super) fn set(&self, uuid: [u8; 6], ms: u16) {
        self.0.lock().entry(uuid).or_default().send_replace(ms);
    }

    /// Watches the tracker's lookback, which starts as `default` if it has none.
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
        let lookbacks = ShotLookbacks::default();
        let uuid = [1; 6];
        lookbacks.set(uuid, 10);
        let subscription = lookbacks.subscribe(uuid, 0);
        assert_eq!(*subscription.borrow(), 10);
        drop(subscription);

        lookbacks.set(uuid, 20);
        assert_eq!(*lookbacks.subscribe(uuid, 0).borrow(), 20);
        assert_eq!(lookbacks.get(uuid), Some(20));
    }
}
