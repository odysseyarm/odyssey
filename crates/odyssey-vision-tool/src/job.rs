//! Background jobs that the UI asks for their result each frame.

use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use tokio::task::{JoinError, JoinHandle};

/// Takes a job that has finished out of `job` and returns its result. `None` while it runs, and
/// then `waker` is told when it finishes.
pub(crate) fn take_finished<T>(
    job: &mut Option<JoinHandle<T>>,
    waker: &Waker,
) -> Option<Result<T, JoinError>> {
    let handle = Pin::new(job.as_mut()?);
    let Poll::Ready(result) = handle.poll(&mut Context::from_waker(waker)) else {
        return None;
    };
    *job = None;
    Some(result)
}
