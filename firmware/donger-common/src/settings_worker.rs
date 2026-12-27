//! What the settings of every board have in common: the list with its flash worker, the flash area
//! and the stored form of a name.

use core::ops::Range;

use cfg_noodle::error::LoadStoreError;
use cfg_noodle::mutex::raw_impls::cs::CriticalSectionRawMutex as NoodleRawMutex;
use cfg_noodle::{NdlDataStorage, StorageList};
use embassy_futures::select::{Either4, select, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};

const READ_QUIET: Duration = Duration::from_millis(100);
const WRITE_QUIET: Duration = Duration::from_secs(1);
const WRITE_MAX_DELAY: Duration = Duration::from_secs(3);

/// The worker writes this often, whether or not anything asked for it.
const WRITE_INTERVAL: Duration = Duration::from_secs(10);

/// How long a reset waits for the settings.
const SETTLE_TIMEOUT: Duration = Duration::from_millis(500);

/// A list of settings nodes and its connection to the flash worker.
#[expect(
    missing_debug_implementations,
    reason = "fields are cfg-noodle and embassy types without Debug"
)]
pub struct SettingsStore {
    pub list: StorageList<NoodleRawMutex>,
    flush: Signal<CriticalSectionRawMutex, ()>,
    /// Raised after the worker has finished a write pass.
    settled: Signal<CriticalSectionRawMutex, ()>,
}

impl SettingsStore {
    #[expect(clippy::new_without_default, reason = "a store is only ever a static")]
    pub const fn new() -> Self {
        Self {
            list: StorageList::new(),
            flush: Signal::new(),
            settled: Signal::new(),
        }
    }

    /// Asks the worker for a write pass.
    pub fn flush_now(&self) {
        self.flush.signal(());
    }

    /// Waits until the worker has completed a write pass, but no longer than 500 ms.
    ///
    /// Callers that reset the chip must go through this. Otherwise the reset can land in the
    /// middle of a page erase, which loses the change and can leave the node undecodable.
    pub async fn wait_settled(&self) {
        // A completion from an earlier pass says nothing about writes queued since then.
        self.settled.reset();
        self.flush_now();
        if with_timeout(SETTLE_TIMEOUT, self.settled.wait())
            .await
            .is_err()
        {
            defmt::warn!(
                "settings did not settle within {} ms, continuing",
                SETTLE_TIMEOUT.as_millis()
            );
        }
    }
}

/// Serves the list of `store` from `flash` forever.
///
/// Reads wait for 100 ms without a new attach, so nodes attached together share one read. Writes
/// wait for 1 s without a new change, at most 3 s after the first, so bursts of changes share one
/// write. [`SettingsStore::flush_now`] writes at once, and so does every 10 s. Every write pass
/// collects garbage and retries a failed write. `on_read_error` receives every failed read; the
/// attaches it was serving keep waiting.
pub async fn run<S: NdlDataStorage>(
    store: &'static SettingsStore,
    flash: &mut S,
    on_read_error: fn(&LoadStoreError<S::Error>),
) -> ! {
    let SettingsStore {
        list,
        flush,
        settled,
    } = store;
    let buf = &mut [0u8; 4080];
    loop {
        // Only bare waits race here. A debounce inside the race would be dropped when another
        // branch wins, losing the wake-up it had already taken; each runs after its branch wins.
        let event = select4(
            list.needs_read(),
            list.needs_write(),
            flush.wait(),
            Timer::after(WRITE_INTERVAL),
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

/// The flash pages that the linker script keeps for the settings.
///
/// # Panics
///
/// Panics if there are fewer than two. The worker needs one to collect garbage into.
pub fn settings_region() -> Range<u32> {
    unsafe extern "C" {
        static __settings_start: u32;
        static __settings_end: u32;
    }
    const PAGE_SIZE: u32 = 4096;
    let start = &raw const __settings_start as u32;
    let end = &raw const __settings_end as u32;
    defmt::info!(
        "[settings] Settings flash region: {:#010x}..{:#010x} (size={}KB)",
        start,
        end,
        (end - start) / 1024
    );
    assert!(end - start >= 2 * PAGE_SIZE);
    start..end
}

/// The stored form of a short string, for `#[cbor(with = "...")]`. One that is too long for its
/// field loses its end.
pub mod text_cbor {
    use core::fmt::Write as Text;

    use cfg_noodle::minicbor::decode::Error;
    use cfg_noodle::minicbor::encode::{Error as EncodeError, Write};
    use cfg_noodle::minicbor::{CborLen as _, Decoder, Encoder};

    /// # Errors
    /// Returns an error if the writer is full.
    pub fn encode<Ctx, W: Write>(
        text: &impl AsRef<str>,
        e: &mut Encoder<W>,
        _ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.str(text.as_ref())?;
        Ok(())
    }

    /// # Errors
    /// Returns an error if there is no text.
    pub fn decode<Ctx, T: Default + Text>(d: &mut Decoder<'_>, _ctx: &mut Ctx) -> Result<T, Error> {
        let mut text = T::default();
        for c in d.str()?.chars() {
            if text.write_char(c).is_err() {
                break;
            }
        }
        Ok(text)
    }

    pub fn cbor_len<Ctx>(text: &impl AsRef<str>, ctx: &mut Ctx) -> usize {
        text.as_ref().cbor_len(ctx)
    }
}
