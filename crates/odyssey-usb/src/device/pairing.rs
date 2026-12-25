//! The pairing attempt of one link.
//!
//! A tracker or dongle reports how pairing ended in an event that names no request. A link
//! therefore has one attempt at a time, and a report belongs to the newest.

use std::sync::Arc;
use std::time::Duration;

use odyssey_protocol::v1::{BondedDevice, PairingError, PairingResult};
use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::debug;

use crate::{Error, Result};

/// How much longer than the requested time an outcome can take. A dongle that finds a tracker at
/// the last moment then has 10 seconds to connect and 10 to bond.
const OUTCOME_MARGIN: Duration = Duration::from_secs(30);
/// How long a peer that acknowledged a cancel has to report the end of its attempt. The report
/// follows the acknowledgement at once, but a dongle can skip it: one that has found a tracker
/// and not bonded with it yet no longer counts as pairing.
const CANCEL_REPORT_TIMEOUT: Duration = Duration::from_millis(500);

type Outcome = std::result::Result<BondedDevice, PairingError>;

#[derive(Clone, Debug)]
enum End {
    Reported(Outcome),
    /// A newer attempt took its place.
    Replaced,
    LinkClosed,
}

#[derive(Debug)]
struct Attempt {
    end: watch::Sender<Option<End>>,
    /// How long the outcome can take, and when that time is over.
    limit: Duration,
    deadline: Instant,
}

impl Attempt {
    fn new(timeout: Duration) -> Self {
        let limit = timeout + OUTCOME_MARGIN;
        Self {
            end: watch::Sender::default(),
            limit,
            deadline: Instant::now() + limit,
        }
    }

    /// Ends the attempt. Returns false if it had ended before, which keeps its first end.
    fn finish(&self, end: End) -> bool {
        self.end.send_if_modified(|current| {
            let running = current.is_none();
            if running {
                *current = Some(end);
            }
            running
        })
    }

    async fn ended(&self) -> End {
        let mut end = self.end.subscribe();
        loop {
            if let Some(end) = end.borrow_and_update().clone() {
                return end;
            }
            end.changed().await.expect("self holds the sender");
        }
    }
}

/// The newest pairing attempt of a link, and how it ended.
#[derive(Debug, Default)]
pub(super) struct Pairing {
    current: Mutex<Option<Arc<Attempt>>>,
}

impl Pairing {
    /// Begins an attempt that the peer gives up after `timeout_ms`. Whoever waits for the
    /// previous one gets [`Error::PairingReplaced`].
    ///
    /// Call it before asking the peer to pair, whose report can follow its answer at once.
    pub(super) fn begin(&self, timeout_ms: u32) {
        let attempt = Attempt::new(Duration::from_millis(timeout_ms.into()));
        let previous = self.current.lock().replace(Arc::new(attempt));
        if let Some(previous) = previous {
            previous.finish(End::Replaced);
        }
    }

    /// Ends the attempt as the peer reported.
    pub(super) fn report(&self, result: PairingResult) {
        let delivered = self
            .current()
            .is_some_and(|attempt| attempt.finish(End::Reported(result.result)));
        if !delivered {
            debug!("pairing result ignored: no attempt is running");
        }
    }

    /// Waits for the end of the attempt that is newest now.
    pub(super) async fn outcome(&self) -> Result<Outcome> {
        let attempt = self
            .current()
            .ok_or(Error::InvalidArgument("pairing was not started"))?;
        let end = tokio::time::timeout_at(attempt.deadline, attempt.ended())
            .await
            .map_err(|_elapsed| Error::Timeout(attempt.limit))?;
        match end {
            End::Reported(outcome) => Ok(outcome),
            End::Replaced => Err(Error::PairingReplaced),
            End::LinkClosed => Err(Error::Closed),
        }
    }

    /// Ends the attempt after the peer acknowledged that it stopped pairing.
    ///
    /// Waits for the peer's own report first. If the caller began a new attempt before it
    /// arrived, the report would end that one.
    pub(super) async fn stopped(&self) {
        let Some(attempt) = self.current() else {
            return;
        };
        if tokio::time::timeout(CANCEL_REPORT_TIMEOUT, attempt.ended())
            .await
            .is_err()
        {
            attempt.finish(End::Reported(Err(PairingError::Cancelled)));
        }
    }

    /// Ends the attempt because the link is gone.
    pub(super) fn close(&self) {
        if let Some(attempt) = self.current() {
            attempt.finish(End::LinkClosed);
        }
    }

    fn current(&self) -> Option<Arc<Attempt>> {
        self.current.lock().clone()
    }
}
