//! Whether another program, such as a game, uses the trackers right now.

use tokio::sync::watch;

/// How many programs on the socket follow the trackers. Clones share the count.
#[derive(Clone, Debug, Default)]
pub(crate) struct AppUse(watch::Sender<usize>);

impl AppUse {
    /// Counts a program until the result is dropped.
    pub(crate) fn start(&self) -> UsingApp {
        self.0.send_modify(|apps| *apps += 1);
        UsingApp(self.0.clone())
    }

    pub(crate) fn is_used(&self) -> bool {
        *self.0.borrow() > 0
    }
}

/// A program that follows the trackers.
#[derive(Debug)]
pub(crate) struct UsingApp(watch::Sender<usize>);

impl Drop for UsingApp {
    fn drop(&mut self) {
        self.0.send_modify(|apps| *apps -= 1);
    }
}
