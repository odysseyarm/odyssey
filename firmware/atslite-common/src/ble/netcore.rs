//! Net-core version query.
//!
//! The net core answers the vendor HCI command `0xFFF1` itself with its version text. A net core
//! without that command forwards the opcode to the SoftDevice Controller, which answers Command
//! Complete with status 0x01 (unknown command). The host then asks the older counter command
//! `0xFFF0`; a counter `N >= 1` means version `0.0.N`. A net core that answers neither is
//! reported as unknown (empty).

// The bt-hci macros test their own `defmt` feature name, which this crate does not declare.
#![expect(
    unexpected_cfgs,
    reason = "bt-hci macros test undeclared defmt feature cfgs in this crate"
)]

use core::cell::RefCell;
use core::fmt::Write as _;

use backon::{EmbassySleeper, ExponentialBuilder, Retryable};
use bt_hci::cmd;
use bt_hci::cmd::SyncCmd;
use bt_hci::controller::ControllerCmdSync;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Timer, with_timeout};
use odyssey_protocol::{FIRMWARE_VERSION_LEN, FirmwareVersionString};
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

/// Version reported by the net core; empty means unknown.
static NETCORE_VERSION: Mutex<CriticalSectionRawMutex, RefCell<FirmwareVersionString>> =
    Mutex::new(RefCell::new(FirmwareVersionString(heapless::String::new())));

/// Raised each time the net core reported its version.
static NETCORE_VERSION_REPORTED: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> =
    embassy_sync::signal::Signal::new();

/// Waits until the net core reports its version, then returns it.
pub async fn reported_netcore_version() -> FirmwareVersionString {
    NETCORE_VERSION_REPORTED.wait().await;
    netcore_version()
}

/// Version of the net-core firmware, empty when the net core did not report one (or not queried
/// yet).
pub fn netcore_version() -> FirmwareVersionString {
    NETCORE_VERSION.lock(|v| v.borrow().clone())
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
                    defmt::warn!("[ble] net-core version query failed (attempt {})", attempt);
                    Err(QueryError::Transient)
                }
                Err(_) => {
                    defmt::warn!(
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

fn store(version: FirmwareVersionString) {
    defmt::info!("[ble] net-core version {=str}", version.as_str());
    NETCORE_VERSION.lock(|v| *v.borrow_mut() = version);
    NETCORE_VERSION_REPORTED.signal(());
}

/// Query the net-core version once the host runner is being polled, and store it for
/// [`netcore_version`]. Gives up quietly, so BLE and USB never depend on the answer.
pub async fn query<C, P>(stack: &Stack<'_, C, P>)
where
    C: Controller + ControllerCmdSync<ReadNetCoreVersion> + ControllerCmdSync<ReadNetCoreRelease>,
    P: PacketPool,
{
    Timer::after_millis(INITIAL_DELAY_MS).await;
    match send(stack, ReadNetCoreVersion::new()).await {
        Ok(ret) => {
            let (len, text) = (ret.len, ret.text);
            let text = text.get(..usize::from(len)).unwrap_or(&text);
            match core::str::from_utf8(text).map(str::parse::<FirmwareVersionString>) {
                Ok(Ok(version)) => store(version),
                _ => defmt::warn!("[ble] net-core version reply is not valid text"),
            }
        }
        Err(QueryError::Unavailable(e)) => {
            defmt::info!("[ble] net-core version unavailable: {:?}", e);
            let Ok(ret) = send(stack, ReadNetCoreRelease::new()).await else {
                return;
            };
            let release = { ret.release };
            if release >= 1 {
                let mut text = heapless::String::<FIRMWARE_VERSION_LEN>::new();
                let _ = write!(text, "0.0.{release}");
                store(FirmwareVersionString(text));
            }
        }
        Err(QueryError::Transient) => {}
    }
}
