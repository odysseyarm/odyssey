//! Dongle firmware updates: the dongles found on USB, the release each is offered, and what shows
//! and starts them.

use std::collections::HashMap;
use std::time::Instant;

use futures::StreamExt as _;
use gpui::{AnyElement, IntoElement as _, ParentElement as _, Styled as _, div};
use odyssey_hub_client::client::{DongleInfo, DongleState};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware::dongle::DongleTarget;
use odyssey_hub_server::firmware::{self, FirmwareEntry, FirmwareManifest};
use tokio::sync::watch;

use super::device_firmware_update::flash_progress;
use super::dongle_task::{DongleOperation, start_update};
use super::update_check::desktop_version;
use super::update_manager::FirmwareUpdateManager;
use super::update_state::FirmwareUpdateState;
use crate::components::ui::{ButtonKind, button};
use crate::runtime;
use crate::theme::Palette;
use crate::views::{dongle_message, linux_guide_button};

#[derive(Clone)]
pub(super) struct VersionSnapshot {
    pub(super) observed_at: Instant,
    pub(super) dongles: Vec<DongleInfo>,
}

#[derive(Clone)]
pub(super) struct DongleJob {
    pub(super) target: DongleTarget,
    pub(super) entry: FirmwareEntry,
    pub(super) state: FirmwareUpdateState,
    pub(super) active: bool,
    pub(super) transferred_at: Option<Instant>,
}

pub(super) struct DongleUpdates {
    pub(super) targets: Vec<DongleTarget>,
    pub(super) jobs: HashMap<String, DongleJob>,
    pub(super) versions: watch::Sender<VersionSnapshot>,
    discovery_error: Option<String>,
}

impl Default for DongleUpdates {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            jobs: HashMap::new(),
            versions: watch::channel(VersionSnapshot {
                observed_at: Instant::now(),
                dongles: Vec::new(),
            })
            .0,
            discovery_error: None,
        }
    }
}

impl FirmwareUpdateManager {
    pub(super) fn set_dongle_versions(&self, dongles: Vec<DongleInfo>) {
        let updates = self.dongles.lock();
        if updates.versions.borrow().dongles != dongles {
            updates.versions.send_replace(VersionSnapshot {
                observed_at: Instant::now(),
                dongles,
            });
        }
    }

    pub(super) fn set_dongle_state(&self, id: &str, state: FirmwareUpdateState) {
        if let Some(job) = self.dongles.lock().jobs.get_mut(id) {
            if state == FirmwareUpdateState::Verifying {
                job.transferred_at = Some(Instant::now());
            }
            job.state = state;
        }
        self.bump();
    }
}

pub(super) fn watch_dongles(manager: FirmwareUpdateManager) {
    runtime::spawn(async move {
        let discovery: eros::Result<()> = async {
            let mut watch = odyssey_usb::find::watch()?;
            loop {
                let targets = firmware::dongle::connected_targets().await?;
                manager.dongles.lock().targets = targets;
                manager.bump();
                if watch.next().await.is_none() {
                    eros::bail!("USB discovery stopped");
                }
            }
        }
        .await;
        if let Err(error) = discovery {
            tracing::warn!("Dongle updater USB discovery failed: {error}");
            manager.dongles.lock().discovery_error = Some(format!(
                "Couldn't search for dongles. Check the USB connection, then close and reopen Odyssey. ({error})"
            ));
            manager.bump();
        }
    });
}

fn offered(
    manifest: &FirmwareManifest,
    installed: [u32; 3],
    identity: FirmwareVersion,
) -> Option<&FirmwareEntry> {
    if installed == [0; 3] {
        return None;
    }
    let entry = firmware::select_firmware(
        manifest,
        "dongle",
        &desktop_version(),
        &semver::Version::new(0, 0, 0),
    )
    .offered?;
    let newer = match identity.known() {
        Some(identity) => entry
            .version
            .parse::<FirmwareVersion>()
            .is_ok_and(|available| available > identity),
        None => firmware::version_newer(installed, entry.version_parts()?),
    };
    newer.then_some(entry)
}

const SETUP_ASSETS: [&str; 5] = [
    "app",
    "bridge-laird",
    "bridge-fanstel",
    "bootloader-laird",
    "bootloader-fanstel",
];

fn supports_setup(entry: &FirmwareEntry) -> bool {
    SETUP_ASSETS
        .iter()
        .all(|key| entry.files.contains_key(*key))
}

/// Each dongle that is plugged in or has a job: where it is, its job, and whether it is
/// plugged in.
///
/// A dongle is found again by its serial number, so one whose update ended may move to another
/// port. The factory bootloader has a serial number of its own, and a running update waits at its
/// port, so what is left goes by the port.
fn rows<'a>(
    jobs: impl Iterator<Item = &'a DongleJob>,
    targets: &[DongleTarget],
) -> Vec<(DongleTarget, Option<DongleJob>, bool)> {
    let mut rows: Vec<_> = jobs
        .map(|job| (job.target.clone(), Some(job.clone()), false))
        .collect();
    let mut left: Vec<_> = targets.iter().collect();
    for by_id in [true, false] {
        left.retain(|target| {
            let row = rows.iter_mut().find(|(listed, job, connected)| {
                !connected
                    && if by_id {
                        job.as_ref().is_some_and(|job| !job.active)
                            && listed.id.eq_ignore_ascii_case(&target.id)
                    } else {
                        listed.same_port(target)
                    }
            });
            let Some((listed, job, connected)) = row else {
                return true;
            };
            if job.as_ref().is_none_or(|job| !job.active) {
                *listed = (*target).clone();
            }
            *connected = true;
            false
        });
    }
    rows.extend(left.into_iter().map(|target| (target.clone(), None, true)));
    rows.sort_by(|(left, _, _), (right, _, _)| left.id.cmp(&right.id));
    rows
}

/// The update offered to, needed by or running on one dongle.
pub(crate) struct DongleUpdate {
    pub(crate) id: String,
    pub(crate) content: AnyElement,
}

/// Why dongles can't be found on USB, for the Devices page.
pub(crate) fn dongle_discovery_error(manager: &FirmwareUpdateManager) -> Option<String> {
    manager.dongles.lock().discovery_error.clone()
}

pub(crate) fn dongle_updates(
    manager: &FirmwareUpdateManager,
    manifest: Option<&FirmwareManifest>,
    p: &Palette,
) -> Vec<DongleUpdate> {
    let updates = manager.dongles.lock();
    let rows = rows(updates.jobs.values(), &updates.targets);
    let versions = updates.versions.borrow().dongles.clone();
    drop(updates);
    let mut shown = Vec::new();
    for (target, job, connected) in rows {
        let info = versions
            .iter()
            .find(|info| info.id.eq_ignore_ascii_case(&target.id));
        let dongle_state = info.map_or(DongleState::Ready, |info| info.state);
        let message = dongle_message(dongle_state);
        let state = job.as_ref().map(|job| &job.state);
        let active = job.as_ref().is_some_and(|job| job.active);
        let done = matches!(state, Some(FirmwareUpdateState::Complete));
        let setup = target.factory_bootloader && !active && !done;
        let retained_entry = job.as_ref().map(|job| &job.entry);
        let entry = retained_entry
            .filter(|entry| !setup || supports_setup(entry))
            .or_else(|| {
                let manifest = manifest?;
                // The hub reports no firmware version for a dongle below protocol 1, which any release replaces.
                if target.in_bootloader || dongle_state == DongleState::UpdateRequired {
                    firmware::select_firmware(
                        manifest,
                        "dongle",
                        &desktop_version(),
                        &semver::Version::new(0, 0, 0),
                    )
                    .offered
                    .filter(|entry| !setup || supports_setup(entry))
                } else {
                    let info = info?;
                    offered(manifest, info.firmware_version, info.firmware_identity)
                }
            });
        let missing_setup = setup && entry.is_none();
        let message = if missing_setup {
            Some("The files for setting up this dongle are missing. Contact Odyssey support.")
        } else {
            message
        };
        let Some(entry) = entry.or(retained_entry).filter(|_| {
            job.is_some() || target.factory_bootloader || dongle_state != DongleState::Unknown
        }) else {
            if let Some(message) = message {
                shown.push(DongleUpdate {
                    content: div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(div().text_sm().text_color(p.warning_ink).child(message))
                        .children(
                            (dongle_state == DongleState::NoUsbPermission).then(|| {
                                linux_guide_button(format!("linux-guide-{}", target.id), p)
                            }),
                        )
                        .into_any_element(),
                    id: target.id,
                });
            }
            continue;
        };
        let mut content = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .text_color(p.fg)
                .child(format!("Firmware update · Version {}", entry.version)),
        );
        if let Some(message) = message {
            content = content.child(div().text_xs().text_color(p.warning_ink).child(message));
        }
        match state {
            Some(FirmwareUpdateState::Flashing { progress, total }) => {
                content = content.child(flash_progress("Updating dongle…", *progress, *total, p));
            }
            Some(FirmwareUpdateState::WaitingForDfu) => {
                content = content.child(div().text_sm().child(
                    "Waiting for the dongle to restart… Leave it plugged into the same USB port.",
                ));
            }
            Some(FirmwareUpdateState::Failed(error)) => {
                content = content
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.danger_ink)
                            .child(error.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.fg_muted)
                            .child(if missing_setup {
                                "Leave the dongle plugged into the same USB port. Contact Odyssey support to get the setup files."
                            } else if target.factory_bootloader {
                                "Leave the dongle plugged into the same USB port. Select Set up dongle again."
                            } else if target.in_bootloader {
                                "Leave the dongle plugged into the same USB port. Select Recover dongle."
                            } else {
                                "Leave the dongle plugged into the same USB port and select Retry update. To start setup again, press the pinhole button on a Laird dongle, or unplug a Fanstel dongle and hold its Bootloader button while you plug it back into the same USB port. Then select Set up dongle."
                            }),
                    );
            }
            Some(state) => {
                content = content.child(
                    div()
                        .text_sm()
                        .text_color(p.accent_ink)
                        .child(state.status_text()),
                );
            }
            None if message.is_some() => {}
            None if setup => {
                content = content.child(
                    div().text_sm().text_color(p.fg_muted).child(
                        "Leave the dongle plugged in and follow the steps on screen. The dongle keeps its factory update mode in case you need it.",
                    ),
                );
            }
            None if target.in_bootloader => {
                content = content.child(
                    div().text_sm().text_color(p.fg_muted).child(
                        "Leave the dongle plugged in until recovery is complete. The dongle won't go back to the previous version on its own.",
                    ),
                );
            }
            None => {
                content = content.child(div().text_sm().text_color(p.fg_muted).child("Do not unplug the dongle or close Odyssey while the firmware update is in progress. Trackers and accessories stop responding until the update is complete."));
            }
        }
        let setup_required = matches!(state, Some(FirmwareUpdateState::DongleSetupRequired));
        let waiting_for_setup = setup_required && !target.in_bootloader;
        if !active && (done || connected && !missing_setup && !waiting_for_setup) {
            let manager = manager.clone();
            let entry = entry.clone();
            let label = if done {
                "Done"
            } else if setup {
                "Set up dongle"
            } else if setup_required || target.in_bootloader {
                "Recover dongle"
            } else if job.is_some() {
                "Retry update"
            } else {
                "Update dongle"
            };
            let key = job
                .as_ref()
                .map_or_else(|| target.id.clone(), |job| job.target.id.clone());
            let (kind, operation) = if setup {
                (ButtonKind::Primary, DongleOperation::Provision)
            } else {
                (ButtonKind::Secondary, DongleOperation::Update)
            };
            let target = target.clone();
            content = content.child(
                div().flex().child(
                    button(format!("update-dongle-{key}"), label, kind, p)
                        .small()
                        .on_click(move |_, _, _| {
                            if done {
                                manager.dongles.lock().jobs.remove(&key);
                                manager.bump();
                            } else {
                                start_update(
                                    manager.clone(),
                                    target.clone(),
                                    entry.clone(),
                                    operation,
                                );
                            }
                        }),
                ),
            );
        }
        shown.push(DongleUpdate {
            id: target.id,
            content: content.into_any_element(),
        });
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(entries: &[(&str, &str)]) -> FirmwareManifest {
        let firmwares: Vec<_> = entries.iter().map(|(version, min_desktop)| {
            serde_json::json!({ "version": version, "requires_bootloader": "0.0.0", "requires_netcore": "0.0.0", "min_desktop": min_desktop, "files": {} })
        }).collect();
        serde_json::from_value(serde_json::json!({ "version": 2, "devices": { "dongle": { "oldest_updatable_bootloader": "0.0.0", "firmwares": firmwares } } })).unwrap()
    }

    #[test]
    fn setup_requires_app_and_both_vendors_packages() {
        let manifest = manifest(&[("0.2.0", "0.0.0")]);
        let mut entry = offered(&manifest, [0, 1, 0], FirmwareVersion::default())
            .unwrap()
            .clone();
        for key in SETUP_ASSETS {
            let asset = serde_json::from_value(serde_json::json!({
                "sha256": "00", "size": 1,
            }))
            .unwrap();
            entry.files.insert(key.into(), asset);
        }
        assert!(supports_setup(&entry));
        for key in SETUP_ASSETS {
            let asset = entry.files.remove(key).unwrap();
            assert!(!supports_setup(&entry), "missing {key}");
            entry.files.insert(key.into(), asset);
        }
    }

    #[test]
    fn newer_release_is_offered_and_current_or_unread_is_not() {
        let manifest = manifest(&[("0.2.0", "0.0.0")]);
        for (installed, want) in [
            ([0, 1, 11], Some("0.2.0")),
            ([0, 2, 0], None),
            ([0, 3, 0], None),
            ([0, 0, 0], None),
        ] {
            let got = offered(&manifest, installed, FirmwareVersion::default())
                .map(|entry| entry.version.as_str());
            assert_eq!(got, want, "{installed:?}");
        }
    }

    #[test]
    fn a_newer_nightly_of_the_same_release_is_offered_and_an_older_one_is_not() {
        let older = "0.2.1-nightly.20261111.t010000.g000000000001";
        let newer = "0.2.1-nightly.20261111.t020000.g000000000002";
        for (bundled, installed, want) in [(newer, older, true), (older, newer, false)] {
            let manifest = manifest(&[(bundled, "0.0.0")]);
            let got = offered(&manifest, [0, 2, 1], installed.parse().unwrap());
            assert_eq!(got.is_some(), want, "{bundled} over {installed}");
        }
    }

    #[test]
    fn release_needing_a_newer_desktop_is_not_offered() {
        let manifest = manifest(&[("0.2.0", "99.0.0")]);
        assert!(offered(&manifest, [0, 1, 0], FirmwareVersion::default()).is_none());
    }

    #[test]
    fn an_older_installable_entry_is_offered_when_the_newest_needs_a_newer_desktop() {
        let manifest = manifest(&[("0.3.0", "99.0.0"), ("0.2.0", "0.0.0")]);
        let got = offered(&manifest, [0, 1, 0], FirmwareVersion::default())
            .map(|entry| entry.version.as_str());
        assert_eq!(got, Some("0.2.0"));
    }
}
