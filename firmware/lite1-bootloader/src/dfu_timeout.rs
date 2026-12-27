//! Timeout for a DFU entry that no host acts on.

use core::cell::Cell;

/// Completes once `timer` fires, unless a download has started by then, in which case it never
/// completes.
pub(crate) async fn abandoned_entry(
    timer: impl Future<Output = ()>,
    download_started: &Cell<bool>,
) {
    timer.await;
    if download_started.get() {
        core::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use core::future::{Future, pending, ready};
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use super::abandoned_entry;

    #[test]
    fn timeout_only_completes_without_a_download() {
        let flag = Cell::new(false);
        let mut context = Context::from_waker(Waker::noop());
        assert_eq!(
            pin!(abandoned_entry(pending(), &flag)).poll(&mut context),
            Poll::Pending
        );
        assert_eq!(
            pin!(abandoned_entry(ready(()), &flag)).poll(&mut context),
            Poll::Ready(())
        );
        flag.set(true);
        assert_eq!(
            pin!(abandoned_entry(ready(()), &flag)).poll(&mut context),
            Poll::Pending
        );
    }
}
