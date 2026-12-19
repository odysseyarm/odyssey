//! The update each unit has started and not yet finished.
//!
//! A record holds the target application version and the images already written,
//! so a unit that comes back in stage2 DFU mode, even after Odyssey restarted, can
//! carry on without rewriting them. The records live in the UI state file
//! (`UiState::firmware_updates`), the same per-machine state the rest of Desktop
//! keeps, and are mirrored in memory for the update tasks and the views.

use std::collections::HashMap;
use std::sync::Arc;

use odyssey_hub_common::config::{
    FailedFirmware, FirmwareFailure, FirmwareUpdateRecord, UiState, UpdateImage,
};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use parking_lot::Mutex;

use super::update_check::is_in_bootloader;
use crate::runtime;
use crate::ui_state::UiStateWriter;

#[derive(Clone, Default)]
pub(super) struct UpdateRecords {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    records: HashMap<[u8; 6], FirmwareUpdateRecord>,
    failed: HashMap<[u8; 6], FailedFirmware>,
    writer: Option<UiStateWriter>,
}

impl Inner {
    /// Queues the disk edit while the caller still holds the lock, so edits reach the
    /// file in the order the in-memory records changed.
    fn persist(&self, edit: impl FnOnce(&mut UiState) + Send + 'static) {
        let Some(writer) = &self.writer else {
            return;
        };
        let pending = writer.update(edit);
        runtime::spawn(async move {
            if let Err(error) = pending.await {
                tracing::warn!("Could not save the firmware update record: {error:?}");
            }
        });
    }

    fn store(&mut self, record: FirmwareUpdateRecord) {
        self.records.insert(record.uuid, record.clone());
        self.persist(move |state| state.remember_firmware_update(record));
    }

    fn remove(&mut self, uuid: [u8; 6]) {
        if self.records.remove(&uuid).is_some() {
            self.persist(move |state| state.forget_firmware_update(uuid));
        }
    }
}

/// Whether `device` runs the application version `target` names.
fn reports_version(device: &Device, target: &str) -> bool {
    let Ok(target) = target.parse::<FirmwareVersion>() else {
        return false;
    };
    match device.firmware_identity.known() {
        Some(identity) => identity == target,
        None => device.firmware_version != [0; 3] && device.firmware_version == target.core,
    }
}

impl UpdateRecords {
    pub(super) fn set_writer(&self, writer: UiStateWriter) {
        self.inner.lock().writer = Some(writer);
    }

    /// Adds the records read from disk at startup. A record made since then wins.
    pub(super) fn load(&self, saved: Vec<FirmwareUpdateRecord>) {
        let mut inner = self.inner.lock();
        for record in saved {
            inner.records.entry(record.uuid).or_insert(record);
        }
    }

    pub(super) fn get(&self, uuid: [u8; 6]) -> Option<FirmwareUpdateRecord> {
        self.inner.lock().records.get(&uuid).cloned()
    }

    /// Notes that an update to `app_version` is starting. What an earlier attempt at the
    /// same version has written stays recorded.
    pub(super) fn begin(&self, uuid: [u8; 6], app_version: &str) {
        let mut inner = self.inner.lock();
        let record = match inner.records.get(&uuid) {
            Some(existing) if existing.app_version == app_version => existing.clone(),
            _ => FirmwareUpdateRecord {
                uuid,
                app_version: app_version.to_owned(),
                written: Vec::new(),
            },
        };
        inner.store(record);
    }

    pub(super) fn mark_written(&self, uuid: [u8; 6], image: UpdateImage) {
        let mut inner = self.inner.lock();
        let Some(record) = inner.records.get(&uuid) else {
            return;
        };
        if record.written.contains(&image) {
            return;
        }
        let mut record = record.clone();
        record.written.push(image);
        inner.store(record);
    }

    pub(super) fn clear(&self, uuid: [u8; 6]) {
        self.inner.lock().remove(uuid);
    }

    /// Adds the failures read from disk at startup. A failure noted since then wins.
    pub(super) fn load_failed(&self, saved: Vec<FailedFirmware>) {
        let mut inner = self.inner.lock();
        for failure in saved {
            inner.failed.entry(failure.uuid).or_insert(failure);
        }
    }

    /// Notes that `app_version` installed on the unit but did not run, for `reason`.
    pub(super) fn fail(&self, uuid: [u8; 6], app_version: &str, reason: FirmwareFailure) {
        let mut inner = self.inner.lock();
        let failure = FailedFirmware {
            uuid,
            app_version: app_version.to_owned(),
            reason,
        };
        inner.failed.insert(uuid, failure.clone());
        inner.persist(move |state| state.remember_failed_firmware(failure));
    }

    /// Why `app_version` failed on the unit, if it did. A different version is not held
    /// against the unit, so a newer release is offered as usual.
    pub(super) fn failure(&self, uuid: [u8; 6], app_version: &str) -> Option<FirmwareFailure> {
        let inner = self.inner.lock();
        let failure = inner.failed.get(&uuid)?;
        (failure.app_version == app_version).then_some(failure.reason)
    }

    pub(super) fn clear_failure(&self, uuid: [u8; 6]) {
        let mut inner = self.inner.lock();
        if inner.failed.remove(&uuid).is_some() {
            inner.persist(move |state| state.forget_failed_firmware(uuid));
        }
    }

    /// Drops the records of units that run their application at the recorded target
    /// version. A unit in `updating` is mid-update and keeps its record.
    pub(super) fn clear_finished(&self, devices: &[Device], updating: impl Fn([u8; 6]) -> bool) {
        let mut inner = self.inner.lock();
        let finished: Vec<_> = inner
            .records
            .values()
            .filter(|record| {
                !updating(record.uuid)
                    && devices.iter().any(|device| {
                        device.uuid == record.uuid
                            && !is_in_bootloader(device)
                            && reports_version(device, &record.app_version)
                    })
            })
            .map(|record| record.uuid)
            .collect();
        for uuid in finished {
            inner.remove(uuid);
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{
        DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
    };

    use super::*;

    fn device(uuid: u8, identity: &str, dfu: DfuMode) -> Device {
        Device {
            uuid: [uuid; 6],
            transport: Transport::Usb,
            control: dfu == DfuMode::None,
            dfu,
            auto_transport: false,
            availability: DeviceAvailability::default(),
            firmware_identity: identity.parse().unwrap_or_default(),
            firmware_version: [0, 0, 0],
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0x5211,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
            gate: DeviceGate::None,
        }
    }

    #[test]
    fn written_images_survive_a_retry_of_the_same_version_only() {
        let records = UpdateRecords::default();
        let uuid = [1; 6];
        assert_eq!(records.get(uuid), None);

        records.begin(uuid, "0.3.0");
        records.mark_written(uuid, UpdateImage::NetCore);
        records.mark_written(uuid, UpdateImage::NetCore);
        records.begin(uuid, "0.3.0");
        assert_eq!(
            records.get(uuid).map(|record| record.written),
            Some(vec![UpdateImage::NetCore])
        );

        records.begin(uuid, "0.4.0");
        assert_eq!(
            records.get(uuid),
            Some(FirmwareUpdateRecord {
                uuid,
                app_version: "0.4.0".into(),
                written: Vec::new(),
            })
        );
        records.clear(uuid);
        assert_eq!(records.get(uuid), None);
        records.mark_written(uuid, UpdateImage::Application);
        assert_eq!(records.get(uuid), None);
    }

    #[test]
    fn record_is_dropped_once_the_unit_runs_the_target_and_not_while_it_updates() {
        let records = UpdateRecords::default();
        records.begin([1; 6], "0.3.0");
        records.begin([2; 6], "0.3.0");
        records.begin([3; 6], "0.3.0");
        records.begin([4; 6], "0.3.0");
        let devices = [
            device(1, "0.3.0", DfuMode::None),
            device(2, "0.3.0", DfuMode::None),
            device(3, "0.2.0", DfuMode::None),
            device(4, "0.3.0", DfuMode::Bootloader),
        ];

        records.clear_finished(&devices, |uuid| uuid == [2; 6]);

        assert_eq!(records.get([1; 6]), None, "runs the target");
        assert!(records.get([2; 6]).is_some(), "still updating");
        assert!(records.get([3; 6]).is_some(), "runs another version");
        assert!(records.get([4; 6]).is_some(), "sits in its bootloader");
    }

    #[test]
    fn records_read_at_startup_do_not_replace_newer_ones() {
        let records = UpdateRecords::default();
        records.begin([1; 6], "0.4.0");
        records.load(vec![
            FirmwareUpdateRecord {
                uuid: [1; 6],
                app_version: "0.3.0".into(),
                written: vec![UpdateImage::Bootloader],
            },
            FirmwareUpdateRecord {
                uuid: [2; 6],
                app_version: "0.3.0".into(),
                written: Vec::new(),
            },
        ]);
        assert_eq!(
            records.get([1; 6]).map(|record| record.app_version),
            Some("0.4.0".into())
        );
        assert!(records.get([2; 6]).is_some());
    }

    #[test]
    fn failed_version_is_held_against_that_version_only_and_a_manual_retry_clears_it() {
        let records = UpdateRecords::default();
        let uuid = [1; 6];
        assert_eq!(records.failure(uuid, "0.3.0"), None);

        records.fail(uuid, "0.3.0", FirmwareFailure::MotionSensor);
        assert_eq!(
            records.failure(uuid, "0.3.0"),
            Some(FirmwareFailure::MotionSensor)
        );
        assert_eq!(records.failure(uuid, "0.3.1"), None, "newer release");
        assert_eq!(records.failure([2; 6], "0.3.0"), None, "other unit");

        records.clear_failure(uuid);
        assert_eq!(records.failure(uuid, "0.3.0"), None);
    }

    #[test]
    fn failures_read_at_startup_do_not_replace_newer_ones() {
        let records = UpdateRecords::default();
        records.fail([1; 6], "0.4.0", FirmwareFailure::MotionSensor);
        records.load_failed(vec![
            FailedFirmware {
                uuid: [1; 6],
                app_version: "0.3.0".into(),
                reason: FirmwareFailure::MotionSensor,
            },
            FailedFirmware {
                uuid: [2; 6],
                app_version: "0.3.0".into(),
                reason: FirmwareFailure::MotionSensor,
            },
        ]);
        assert!(records.failure([1; 6], "0.4.0").is_some());
        assert!(records.failure([2; 6], "0.3.0").is_some());
    }
}
