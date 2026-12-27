//! Net-core version query.
//!
//! The net core answers the vendor HCI command `0xFFF1` itself with its version text. A net core
//! without that command forwards the opcode to the SoftDevice Controller, which answers Command
//! Complete with status 0x01 (unknown command). The host then asks the older counter command
//! `0xFFF0`; a counter `N >= 1` means version `0.0.N`. A net core that answers neither is
//! reported as unknown.

use core::cell::Cell;
use core::fmt::Write as _;

use backon::{EmbassySleeper, ExponentialBuilder, Retryable};
use bt_hci::cmd;
use bt_hci::cmd::SyncCmd;
use bt_hci::controller::ControllerCmdSync;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Timer, with_timeout};
use odyssey_protocol::{FIRMWARE_VERSION_LEN, FirmwareVersion};
use trouble_host::prelude::{Controller, PacketPool, Stack};

cmd! {
    /// Vendor command (OGF 0x3F, OCF 0x3F1) that returns the net-core version text.
    ReadNetCoreVersion(VENDOR_SPECIFIC, 0x3F1) {
        Params = ();
        ReadNetCoreVersionReturn {
            len: u8,
            text: [u8; FIRMWARE_VERSION_LEN],
        }
    }
}

cmd! {
    /// Vendor command (OGF 0x3F, OCF 0x3F0) that returns the release counter of an older net core.
    ReadNetCoreRelease(VENDOR_SPECIFIC, 0x3F0) {
        Params = ();
        ReadNetCoreReleaseReturn {
            release: u16,
        }
    }
}

static NETCORE_VERSION: Mutex<CriticalSectionRawMutex, Cell<FirmwareVersion>> =
    Mutex::new(Cell::new(FirmwareVersion::Unknown));

/// Version of the net-core firmware, unknown when not reported (or not queried yet).
pub fn netcore_version() -> FirmwareVersion {
    NETCORE_VERSION.lock(Cell::get)
}

/// Pause before the first query, so the net core has a moment to start answering.
const INITIAL_DELAY_MS: u64 = 100;
/// Delay before the second query. Each later retry waits twice as long as the one before. The
/// retries together give the net core a few seconds to start answering before giving up.
const RETRY_MIN_DELAY: core::time::Duration = core::time::Duration::from_millis(250);
/// Queries made in total, the first included.
const MAX_ATTEMPTS: usize = 5;
/// `Stack::command` first waits for the host to finish initializing, so this covers that too.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

enum QueryError {
    /// The controller answered but does not implement the command; retrying cannot help.
    Unavailable(bt_hci::param::Error),
    /// The query failed or timed out. The net core may still be starting.
    Transient,
}

/// Sends `command` and retries with backoff while the net core may still be starting.
async fn send<C, P, T>(stack: &Stack<'_, C, P>, command: T) -> Result<T::Return, QueryError>
where
    C: Controller + ControllerCmdSync<T>,
    P: PacketPool,
    T: SyncCmd + Copy,
{
    let mut attempts = 0usize;
    (|| {
        let attempt = attempts;
        attempts += 1;
        async move {
            match with_timeout(ATTEMPT_TIMEOUT, stack.command(command)).await {
                Ok(Ok(ret)) => Ok(ret),
                Ok(Err(trouble_host::BleHostError::BleHost(trouble_host::Error::Hci(e)))) => {
                    Err(QueryError::Unavailable(e))
                }
                Ok(Err(_)) => {
                    warn!("[ble] net-core version query failed (attempt {})", attempt);
                    Err(QueryError::Transient)
                }
                Err(_) => {
                    warn!(
                        "[ble] net-core version query timed out (attempt {})",
                        attempt
                    );
                    Err(QueryError::Transient)
                }
            }
        }
    })
    .retry(
        ExponentialBuilder::default()
            .with_min_delay(RETRY_MIN_DELAY)
            .with_factor(2.0)
            .with_max_times(MAX_ATTEMPTS - 1),
    )
    .sleep(EmbassySleeper)
    .when(|e| matches!(e, QueryError::Transient))
    .await
}

fn store(text: &str, answered: impl Fn(&str)) {
    let Ok(version) = text.parse() else {
        warn!("[ble] unrecognized net-core version");
        return;
    };
    NETCORE_VERSION.lock(|v| v.set(version));
    info!("[ble] net-core version {}", text);
    answered(text);
}

/// Queries the net-core version once the host runner is being polled, and stores it for
/// [`netcore_version`]. Calls `answered` with a version that it recognizes. Gives up quietly, so
/// BLE and USB never depend on the answer.
pub(crate) async fn query<C, P>(stack: &Stack<'_, C, P>, answered: impl Fn(&str))
where
    C: Controller + ControllerCmdSync<ReadNetCoreVersion> + ControllerCmdSync<ReadNetCoreRelease>,
    P: PacketPool,
{
    Timer::after_millis(INITIAL_DELAY_MS).await;
    match send(stack, ReadNetCoreVersion::new()).await {
        Ok(ret) => {
            let text = ret.text;
            match text
                .get(..usize::from(ret.len))
                .and_then(|s| core::str::from_utf8(s).ok())
            {
                Some(stamp) => store(stamp, answered),
                None => warn!("[ble] invalid net-core version reply"),
            }
        }
        Err(QueryError::Unavailable(e)) => {
            info!("[ble] net-core version unavailable: {:?}", e);
            let Ok(ret) = send(stack, ReadNetCoreRelease::new()).await else {
                return;
            };
            let release = { ret.release };
            if release >= 1 {
                let mut text = heapless::String::<FIRMWARE_VERSION_LEN>::new();
                write!(text, "0.0.{release}").expect("a u16 patch fits the version buffer");
                store(&text, answered);
            }
        }
        Err(QueryError::Transient) => {}
    }
}
