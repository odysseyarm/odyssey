//! The flash worker for a cfg-noodle settings list.

use cfg_noodle::error::LoadStoreError;
use cfg_noodle::mutex_traits::ScopedRawMutex;
use cfg_noodle::{NdlDataStorage, StorageList};
use embassy_futures::select::{Either4, select, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};

const READ_QUIET: Duration = Duration::from_millis(100);
const WRITE_QUIET: Duration = Duration::from_secs(1);
const WRITE_MAX_DELAY: Duration = Duration::from_secs(3);

/// Serves `list` from `flash` forever.
///
/// Reads wait for 100 ms without a new attach, so nodes attached together share one read. Writes
/// wait for 1 s without a new change, at most 3 s after the first, so bursts of changes share one
/// write. `flush` writes at once, and so does every `interval`. Every write pass collects garbage,
/// retries a failed write, and then raises `settled`. `on_read_error` receives every failed read;
/// the attaches it was serving keep waiting.
///
/// Since: Unreleased.
pub async fn run<R, S, const KEPT: usize>(
    list: &'static StorageList<R, KEPT>,
    flash: &mut S,
    buf: &mut [u8],
    flush: &Signal<CriticalSectionRawMutex, ()>,
    settled: &Signal<CriticalSectionRawMutex, ()>,
    interval: Duration,
    on_read_error: fn(&LoadStoreError<S::Error>),
) -> !
where
    R: ScopedRawMutex + Sync,
    S: NdlDataStorage,
{
    loop {
        // Only bare waits race here. A debounce inside the race would be dropped when another
        // branch wins, losing the wake-up it had already taken; each runs after its branch wins.
        let event = select4(
            list.needs_read(),
            list.needs_write(),
            flush.wait(),
            Timer::after(interval),
        )
        .await;
        match event {
            Either4::First(()) => {
                quiet(|| list.needs_read(), READ_QUIET, READ_QUIET * 10).await;
                match list.process_reads(flash, buf).await {
                    Ok(report) => defmt::debug!("settings read: {:?}", report),
                    Err(error) => {
                        defmt::error!("settings read failed: {:?}", error);
                        on_read_error(&error);
                    }
                }
                continue;
            }
            Either4::Second(()) => {
                select(
                    quiet(|| list.needs_write(), WRITE_QUIET, WRITE_MAX_DELAY),
                    flush.wait(),
                )
                .await;
            }
            Either4::Third(()) | Either4::Fourth(()) => {}
        }
        let retry_write = match list.process_writes(flash, buf).await {
            Ok(report) => {
                defmt::debug!("settings write: {:?}", report);
                false
            }
            Err(error) => {
                defmt::debug!("settings write skipped: {:?}", error);
                true
            }
        };
        if let Err(error) = list.process_garbage(flash, buf).await {
            defmt::error!("settings garbage collection failed: {:?}", error);
            continue;
        }
        if retry_write && let Err(error) = list.process_writes(flash, buf).await {
            defmt::error!("settings write retry failed: {:?}", error);
            continue;
        }
        settled.signal(());
    }
}

/// Returns once `wake` stays quiet for `gap`, or `max` after the call.
async fn quiet<F: Future<Output = ()>>(mut wake: impl FnMut() -> F, gap: Duration, max: Duration) {
    let deadline = Instant::now() + max;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left == Duration::from_ticks(0) || with_timeout(gap.min(left), wake()).await.is_err() {
            return;
        }
    }
}
