//! Runs one dongle's firmware update or setup on the tokio runtime, then waits for the dongle to
//! come back reporting the expected version.

use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use eros::Context as _;
use futures::FutureExt as _;
use odyssey_hub_client::client::DongleState;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware::FirmwareEntry;
use odyssey_hub_server::firmware::dongle::{
    self, DongleTarget, DongleUpdateError, DongleUpdateProgress,
};
use tokio::sync::watch;

use super::dongle_update::{DongleJob, VersionSnapshot};
use super::update_manager::FirmwareUpdateManager;
use super::update_state::FirmwareUpdateState;
use crate::runtime;

struct Claim {
    manager: FirmwareUpdateManager,
    id: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(job) = self.manager.dongles.lock().jobs.get_mut(&self.id) {
            job.active = false;
            if !matches!(
                job.state,
                FirmwareUpdateState::Complete
                    | FirmwareUpdateState::Failed(_)
                    | FirmwareUpdateState::DongleSetupRequired
            ) {
                job.state = FirmwareUpdateState::Failed(
                    "The dongle update stopped before it could be completed.".into(),
                );
            }
        }
        self.manager.bump();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DongleOperation {
    Update,
    Provision,
}

pub(super) fn start_update(
    manager: FirmwareUpdateManager,
    target: DongleTarget,
    entry: FirmwareEntry,
    operation: DongleOperation,
) {
    let id = target.id.clone();
    let mut updates = manager.dongles.lock();
    if updates
        .jobs
        .iter()
        .any(|(key, job)| job.active && (key == &id || job.target.same_port(&target)))
    {
        return;
    }
    updates.jobs.retain(|_, job| !job.target.same_port(&target));
    updates.jobs.insert(
        id.clone(),
        DongleJob {
            target: target.clone(),
            entry: entry.clone(),
            state: FirmwareUpdateState::Downloading,
            active: true,
            transferred_at: None,
        },
    );
    let versions = updates.versions.subscribe();
    drop(updates);
    manager.bump();
    let claim = Claim {
        manager: manager.clone(),
        id: id.clone(),
    };
    runtime::spawn(async move {
        let _claim = claim;
        let result = AssertUnwindSafe(run_update(
            &manager, &id, target, entry, operation, versions,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(eros::error!("An unknown error occurred.")));
        match result {
            Ok(state) => manager.set_dongle_state(&id, state),
            Err(error) => {
                tracing::error!("Dongle {id} update failed: {error:?}");
                manager.set_dongle_state(
                    &id,
                    FirmwareUpdateState::Failed(format!(
                        "The dongle update stopped before it could be completed. ({})",
                        crate::error_message(&error)
                    )),
                );
            }
        }
    });
}

async fn run_update(
    manager: &FirmwareUpdateManager,
    id: &str,
    target: DongleTarget,
    entry: FirmwareEntry,
    operation: DongleOperation,
    versions: watch::Receiver<VersionSnapshot>,
) -> eros::Result<FirmwareUpdateState> {
    let expected: FirmwareVersion = entry.version.parse().map_err(|_unreadable| {
        eros::error!("Couldn't read the version of the dongle update. Contact Odyssey support.")
    })?;
    let progress_manager = manager.clone();
    let key = id.to_owned();
    let on_progress = move |progress| {
        let state = match progress {
            DongleUpdateProgress::Downloading => FirmwareUpdateState::Downloading,
            DongleUpdateProgress::WaitingForBootloader => FirmwareUpdateState::WaitingForDfu,
            DongleUpdateProgress::Flashing { written, total } => FirmwareUpdateState::Flashing {
                progress: written,
                total,
            },
            DongleUpdateProgress::Reconnecting => FirmwareUpdateState::Verifying,
            DongleUpdateProgress::WaitingForButton => FirmwareUpdateState::WaitingForDongleButton,
            DongleUpdateProgress::InstallingBootloader => {
                FirmwareUpdateState::InstallingDongleBootloader
            }
        };
        progress_manager.set_dongle_state(&key, state);
    };
    let result = match operation {
        DongleOperation::Update => dongle::update_dongle(target, entry, on_progress).await,
        DongleOperation::Provision => dongle::provision_dongle(target, entry, on_progress).await,
    };
    let returned_id = match result {
        Err(DongleUpdateError::ProvisioningRequired | DongleUpdateError::BootloaderTimeout)
            if operation == DongleOperation::Update =>
        {
            return Ok(FirmwareUpdateState::DongleSetupRequired);
        }
        result => result.context("Dongle firmware update failed")?,
    };
    let transferred_at = manager
        .dongles
        .lock()
        .jobs
        .get(id)
        .and_then(|job| job.transferred_at)
        .ok_or_else(|| eros::error!("Couldn't finish sending the update to the dongle."))?;
    wait_for_version(versions, &returned_id, expected, transferred_at).await?;
    Ok(FirmwareUpdateState::Complete)
}

async fn wait_for_version(
    mut versions: watch::Receiver<VersionSnapshot>,
    id: &str,
    expected: FirmwareVersion,
    transferred_at: Instant,
) -> eros::Result<()> {
    let wait = async {
        loop {
            {
                let snapshot = versions.borrow_and_update();
                if snapshot.observed_at >= transferred_at
                    && snapshot.dongles.iter().any(|info| {
                        info.state == DongleState::Ready
                            && info.id.eq_ignore_ascii_case(id)
                            && info.firmware_identity == expected
                    })
                {
                    return Ok(());
                }
            }
            versions
                .changed()
                .await
                .context("Hub stopped reporting dongle versions")?;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait).await
        .map_err(|_elapsed| eros::error!("Couldn't confirm that the dongle is running firmware {expected}. Check its version before trying again."))?
}

#[cfg(test)]
mod tests {
    use odyssey_hub_client::client::DongleInfo;

    use super::*;

    fn info(id: &str, version: &str) -> DongleInfo {
        let firmware_identity: FirmwareVersion = version.parse().unwrap();
        DongleInfo {
            id: id.into(),
            firmware_version: firmware_identity.core,
            firmware_identity,
            protocol_version: [0; 3],
            connected_devices: Vec::new(),
            bonded_trackers: Vec::new(),
            state: DongleState::Ready,
        }
    }

    #[tokio::test]
    async fn completion_requires_fresh_full_identity_and_expected_version() {
        let old = "0.1.13-nightly.20261111.t010000.g000000000001";
        let new = "0.1.13-nightly.20261111.t020000.g000000000002";
        let transferred = Instant::now();
        let (sender, receiver) = watch::channel(VersionSnapshot {
            observed_at: transferred.checked_sub(Duration::from_secs(1)).unwrap(),
            dongles: vec![info("0011223344556677", new)],
        });
        let wait = wait_for_version(
            receiver,
            "0011223344556677",
            new.parse().unwrap(),
            transferred,
        );
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        for dongle in [
            DongleInfo {
                state: DongleState::UpdateRequired,
                ..info("0011223344556677", new)
            },
            info("8899223344556677", new),
            info("0011223344556677", "0.1.12"),
            info("0011223344556677", old),
        ] {
            sender.send_replace(VersionSnapshot {
                observed_at: Instant::now(),
                dongles: vec![dongle],
            });
            assert!(futures::poll!(&mut wait).is_pending());
        }
        sender.send_replace(VersionSnapshot {
            observed_at: Instant::now(),
            dongles: vec![info("0011223344556677", new)],
        });
        wait.await.unwrap();
    }
}
