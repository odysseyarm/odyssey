//! One task per USB device that is being opened. A device that never answers, or whose connection
//! panics, then costs only its own task and not the scan that finds every other device.

use std::collections::{HashMap, HashSet};

use tokio::task::{AbortHandle, JoinError, JoinSet};

/// Running probes by opaque USB id, with what each of them finds out.
pub(super) struct Probes<T> {
    tasks: JoinSet<T>,
    /// A task that isn't here was given up, so nobody wants its result.
    running: HashMap<String, AbortHandle>,
    /// Every USB id a probe was started for, until its device is gone.
    seen: HashSet<String>,
}

impl<T: Send + 'static> Probes<T> {
    pub(super) fn new() -> Self {
        Self {
            tasks: JoinSet::new(),
            running: HashMap::new(),
            seen: HashSet::new(),
        }
    }

    pub(super) fn is_running(&self, usb_id: &str) -> bool {
        self.running.contains_key(usb_id)
    }

    /// Starts a probe for a device that has none running. Returns whether it is the device's first.
    pub(super) fn start(
        &mut self,
        usb_id: &str,
        probe: impl Future<Output = T> + Send + 'static,
    ) -> bool {
        if self.is_running(usb_id) {
            return false;
        }
        let task = self.tasks.spawn(probe);
        self.running.insert(usb_id.to_owned(), task);
        self.seen.insert(usb_id.to_owned())
    }

    /// Gives up on devices that are gone.
    pub(super) fn retain(&mut self, present: &HashSet<String>) {
        self.seen.retain(|usb_id| present.contains(usb_id));
        self.running.retain(|usb_id, task| {
            let present = present.contains(usb_id);
            if !present {
                task.abort();
            }
            present
        });
    }

    /// The next probe that finishes. Waits forever while none is running. Cancel safe.
    pub(super) async fn finished(&mut self) -> (String, Result<T, JoinError>) {
        while let Some(result) = self.tasks.join_next_with_id().await {
            let task = match &result {
                Ok((task, _)) => *task,
                Err(error) => error.id(),
            };
            let usb_id = self
                .running
                .iter()
                .find(|(_, running)| running.id() == task)
                .map(|(usb_id, _)| usb_id.clone());
            if let Some(usb_id) = usb_id {
                self.running.remove(&usb_id);
                return (usb_id, result.map(|(_, found)| found));
            }
        }
        std::future::pending().await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_probe_that_hangs_or_panics_holds_up_no_other() {
        let mut probes = Probes::new();
        assert!(probes.start("hangs", std::future::pending()));
        assert!(probes.start("panics", async { panic!("a broken descriptor") }));
        assert!(probes.start("works", async { 1 }));
        assert!(!probes.start("hangs", async { 2 }), "one probe at a time");

        let mut finished = HashMap::new();
        for _ in 0..2 {
            let (usb_id, result) = probes.finished().await;
            finished.insert(usb_id, result.ok());
        }
        let expected = [("panics".to_owned(), None), ("works".to_owned(), Some(1))];
        assert_eq!(finished, HashMap::from(expected));
        assert!(probes.is_running("hangs"));
        assert!(!probes.start("panics", async { 3 }), "not its first");
        assert_eq!(probes.finished().await.1.unwrap(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_comes_from_a_device_that_is_gone() {
        let mut probes = Probes::new();
        probes.start("unplugged", async { 1 });
        probes.start("hangs", std::future::pending());
        // The first one is done already, but nobody asked for its result yet.
        tokio::task::yield_now().await;
        probes.retain(&HashSet::new());
        assert!(!probes.is_running("unplugged") && !probes.is_running("hangs"));
        let nothing = tokio::time::timeout(Duration::from_secs(60), probes.finished()).await;
        nothing.unwrap_err();
        assert!(probes.start("unplugged", async { 2 }), "a new device");
    }
}
