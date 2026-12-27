//! Probes that read a unit's net core and bootloader versions after it connects, retrying
//! while the unit is still starting, and hand the result to the unit's handler.

use std::time::Duration;

use backon::Retryable as _;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::Capabilities;
use odyssey_usb::Result;
use odyssey_usb::device::VmDevice;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tracing::debug;

use super::messages::DeviceTaskMessage;

/// How a read of a device property reaches the application.
#[derive(Clone)]
pub(super) enum ProbeLink {
    /// USB control endpoint: a unit on the cable.
    Control(VmDevice),
    /// The packet stream: a unit reached over Bluetooth through a dongle.
    Packets(VmDevice),
}

impl ProbeLink {
    async fn read(&self) -> Result<FirmwareVersion> {
        Ok(self.device().read_netcore_version().await?.into())
    }

    async fn read_bootloader_version(&self) -> Result<FirmwareVersion> {
        Ok(self.device().read_bootloader_version().await?.into())
    }

    fn device(&self) -> &VmDevice {
        let (Self::Control(device) | Self::Packets(device)) = self;
        device
    }
}

/// Gaps before each net core read.
pub(super) const NETCORE_PROBE_DELAYS_S: [u64; 6] = [0, 1, 2, 4, 8, 15];

/// Polls `read` for the net core version. Returns the version to report to the
/// handler, or `None` to leave it unknown.
///
/// The application asks the net core itself once its BLE host is running and
/// keeps asking while the net core is still starting, so a read right after
/// connecting can legitimately come back empty. The probe retries with growing
/// gaps, and gives up for good after the last one: polling forever would only
/// compete with the handler for the link. A failed or unanswered read never
/// affects the device itself and leaves the version unknown.
///
/// An empty answer is only reported (as settled) when `settle_unreported` and the
/// *final* read itself answered empty: a net core that still says nothing after
/// every retry has no version to report. An error or timeout after an empty
/// answer clears that, because the last word from the unit is then "no answer",
/// not "none".
async fn probe_net_core<F, Fut>(
    delays_s: &[u64],
    settle_unreported: bool,
    is_closed: impl Fn() -> bool,
    mut read: F,
) -> Option<FirmwareVersion>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<FirmwareVersion>>,
{
    let (first_delay_s, later_delays_s) = delays_s.split_first()?;
    sleep(Duration::from_secs(*first_delay_s)).await;
    let outcome = (|| {
        let pending = (!is_closed()).then(&mut read);
        async {
            let Some(pending) = pending else {
                return Err(ProbeMiss::Closed);
            };
            match tokio::time::timeout(Duration::from_secs(3), pending).await {
                Ok(Ok(version)) if version.known().is_none() => {
                    debug!("Net core version not reported yet");
                    Err(ProbeMiss::Unreported)
                }
                Ok(Ok(version)) => Ok(version),
                Ok(Err(e)) => {
                    debug!("Could not read the net core version: {e}");
                    Err(ProbeMiss::NoAnswer)
                }
                Err(_) => {
                    debug!("Reading the net core version timed out");
                    Err(ProbeMiss::NoAnswer)
                }
            }
        }
    })
    .retry(later_delays_s.iter().map(|&s| Duration::from_secs(s)))
    .when(|miss| !matches!(miss, ProbeMiss::Closed))
    .await;
    match outcome {
        Ok(version) => Some(version),
        Err(ProbeMiss::Unreported) => settle_unreported.then(FirmwareVersion::default),
        Err(ProbeMiss::Closed | ProbeMiss::NoAnswer) => None,
    }
}

/// Why one net core read produced no version.
enum ProbeMiss {
    /// The device went away: stop probing.
    Closed,
    /// The net core answered with no version: it has not reported one yet.
    Unreported,
    /// The read failed or timed out.
    NoAnswer,
}

/// Reads the net core version over `link` and hands it to the device's handler
/// task. See [`probe_net_core`] for when a reading counts.
///
/// Over the cable a settled empty answer is real (the net core predates version
/// reporting). Over Bluetooth an empty answer is also what an unanswered read
/// looks like, so only a real version is reported there. A device protocol that
/// cannot carry the property never starts a probe and stays unknown.
pub(super) fn spawn_netcore_probe(link: ProbeLink, handler: mpsc::Sender<DeviceTaskMessage>) {
    let hello = link.device().hello();
    if hello.netcore_version.known().is_some()
        || !hello.capabilities.contains(Capabilities::NETCORE_VERSION)
        || !link.device().control_ready()
    {
        return;
    }
    tokio::spawn(async move {
        let over_control = matches!(link, ProbeLink::Control(_));
        let version = probe_net_core(
            &NETCORE_PROBE_DELAYS_S,
            over_control,
            || handler.is_closed(),
            || link.read(),
        )
        .await;
        if let Some(version) = version {
            let _ = handler
                .send(DeviceTaskMessage::SetNetCoreVersion(version))
                .await;
        }
    });
}

/// Polls `read` for the bootloader version. Returns the version to report to
/// the handler, or `None` when no read ever answered.
///
/// Unlike the net core, the application answers from flash at once, so any
/// answer settles the probe, including unknown from a bootloader that
/// predates the version record. Only a failed or timed-out read is retried.
async fn probe_bootloader<F, Fut>(
    delays_s: &[u64],
    is_closed: impl Fn() -> bool,
    mut read: F,
) -> Option<FirmwareVersion>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<FirmwareVersion>>,
{
    let (first_delay_s, later_delays_s) = delays_s.split_first()?;
    sleep(Duration::from_secs(*first_delay_s)).await;
    (|| {
        let pending = (!is_closed()).then(&mut read);
        async {
            let Some(pending) = pending else {
                return Err(ProbeMiss::Closed);
            };
            match tokio::time::timeout(Duration::from_secs(3), pending).await {
                Ok(Ok(version)) => Ok(version),
                Ok(Err(e)) => {
                    debug!("Could not read the bootloader version: {e}");
                    Err(ProbeMiss::NoAnswer)
                }
                Err(_) => {
                    debug!("Reading the bootloader version timed out");
                    Err(ProbeMiss::NoAnswer)
                }
            }
        }
    })
    .retry(later_delays_s.iter().map(|&s| Duration::from_secs(s)))
    .when(|miss| !matches!(miss, ProbeMiss::Closed))
    .await
    .ok()
}

/// Reads the bootloader version over `link` and hands it to the device's handler
/// task. A device protocol that cannot carry the property never starts a probe
/// and stays unknown.
pub(super) fn spawn_bootloader_probe(link: ProbeLink, handler: mpsc::Sender<DeviceTaskMessage>) {
    let hello = link.device().hello();
    if hello.bootloader_version.known().is_some()
        || !hello
            .capabilities
            .contains(Capabilities::BOOTLOADER_VERSION)
        || !link.device().control_ready()
    {
        return;
    }
    tokio::spawn(async move {
        let version = probe_bootloader(
            &NETCORE_PROBE_DELAYS_S,
            || handler.is_closed(),
            || link.read_bootloader_version(),
        )
        .await;
        if let Some(version) = version {
            let _ = handler
                .send(DeviceTaskMessage::SetBootloaderVersion(version))
                .await;
        }
    });
}

/// Starts the net core and bootloader probes over the packet stream for a unit whose only link is
/// Bluetooth. The handler only has a weak sender for its own channel, so that it doesn't keep
/// the channel open itself. The probes do, until they have an answer or give up.
pub(super) fn spawn_packet_probes(
    handler: &mpsc::WeakSender<DeviceTaskMessage>,
    events: &VmDevice,
) {
    if let Some(handler) = handler.upgrade() {
        spawn_netcore_probe(ProbeLink::Packets(events.clone()), handler.clone());
        spawn_bootloader_probe(ProbeLink::Packets(events.clone()), handler);
    }
}

#[cfg(test)]
mod netcore_probe_tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    fn v(text: &str) -> FirmwareVersion {
        text.parse().expect("valid version")
    }

    #[expect(clippy::unnecessary_wraps, reason = "scripted reads are results")]
    fn unreported() -> Result<FirmwareVersion> {
        Ok(FirmwareVersion::default())
    }

    /// Runs the probe against a scripted unit. The script must cover every read.
    async fn probe(
        script: Vec<Result<FirmwareVersion>>,
        settle_unreported: bool,
    ) -> Option<FirmwareVersion> {
        let delays = vec![0u64; script.len()];
        let script = RefCell::new(VecDeque::from(script));
        probe_net_core(
            &delays,
            settle_unreported,
            || false,
            || {
                let next = script
                    .borrow_mut()
                    .pop_front()
                    .expect("read past the script");
                async move { next }
            },
        )
        .await
    }

    fn failed() -> Result<FirmwareVersion> {
        Err(odyssey_usb::Error::Closed)
    }

    #[tokio::test]
    async fn unreported_on_every_read_settles_as_unknown_over_the_cable() {
        assert_eq!(
            probe(vec![unreported(), unreported(), unreported()], true).await,
            Some(FirmwareVersion::default())
        );
    }

    #[tokio::test]
    async fn unreported_over_bluetooth_stays_unknown() {
        assert_eq!(
            probe(vec![unreported(), unreported(), unreported()], false).await,
            None
        );
    }

    #[tokio::test]
    async fn unreported_followed_by_no_answer_stays_unknown() {
        assert_eq!(
            probe(vec![unreported(), failed(), failed()], true).await,
            None
        );
    }

    #[tokio::test]
    async fn unreported_is_settled_only_by_the_final_read_answering_so() {
        assert_eq!(
            probe(vec![failed(), unreported(), unreported()], true).await,
            Some(FirmwareVersion::default())
        );
        assert_eq!(
            probe(vec![unreported(), unreported(), failed()], true).await,
            None
        );
    }

    #[tokio::test]
    async fn a_reported_version_is_reported_at_once() {
        assert_eq!(
            probe(vec![unreported(), Ok(v("0.1.0"))], false).await,
            Some(v("0.1.0"))
        );
        let dev = "0.1.1-dev+gabcdef012345";
        assert_eq!(probe(vec![Ok(v(dev))], false).await, Some(v(dev)));
    }

    #[tokio::test]
    async fn a_closed_handler_stops_the_probe() {
        let reads = RefCell::new(0);
        let out = probe_net_core(
            &[0, 0],
            true,
            || true,
            || {
                *reads.borrow_mut() += 1;
                async { unreported() }
            },
        )
        .await;
        assert_eq!(out, None);
        assert_eq!(*reads.borrow(), 0);
    }

    async fn probe_bootloader_script(
        script: Vec<Result<FirmwareVersion>>,
    ) -> Option<FirmwareVersion> {
        let delays = vec![0u64; script.len()];
        let script = RefCell::new(VecDeque::from(script));
        probe_bootloader(
            &delays,
            || false,
            || {
                let next = script
                    .borrow_mut()
                    .pop_front()
                    .expect("read past the script");
                async move { next }
            },
        )
        .await
    }

    #[tokio::test]
    async fn bootloader_without_a_record_settles_as_unknown() {
        assert_eq!(
            probe_bootloader_script(vec![unreported()]).await,
            Some(FirmwareVersion::default())
        );
    }

    #[tokio::test]
    async fn bootloader_read_is_retried_after_a_failed_read() {
        assert_eq!(
            probe_bootloader_script(vec![failed(), Ok(v("0.2.1-dev"))]).await,
            Some(v("0.2.1-dev"))
        );
    }

    #[tokio::test]
    async fn bootloader_stays_unknown_when_no_read_answers() {
        assert_eq!(
            probe_bootloader_script(vec![failed(), failed()]).await,
            None
        );
    }
}
