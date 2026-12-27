//! Firmware update state shared by the update tasks and the views, plus the
//! bootloader floor that gates Bluetooth updates of ATS Lite units.
//!
//! `update_task.rs` runs updates on tokio and writes progress here; the views
//! (`device_firmware_update.rs`) read it and redraw when the ticker fires.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, Global};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::config;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware;
use parking_lot::Mutex;

use super::update_record::UpdateRecords;
use super::update_state::FirmwareUpdateState;
use super::update_task::resume_firmware_update;
use crate::hub::HubHandle;
use crate::runtime;
use crate::ui_state::UiStateWriter;

/// Lowest ATS Lite stage2 bootloader that OTA, over Bluetooth or USB, may rely on: `0.0.3`.
///
/// The released stage2 bootloaders `0.0.1` and `0.0.2` do not bound their net-core
/// install retries. A net-core update that goes wrong over OTA can leave
/// such a unit retrying in the bootloader with only USB left to recover it. `0.0.3`
/// bounds the retries, so every OTA update of an ATS Lite is allowed only
/// for a unit that reports `0.0.3` or newer.
///
/// The unit reports its bootloader through the device's `BootloaderVersion`
/// property (`Device::bootloader_version`), read from the record the bootloader
/// leaves in flash. A bootloader that predates the record reports nothing, so
/// such a unit is updated over USB DFU, which can rewrite the bootloader, until it
/// runs one that carries the record. [`radio_ota_bootloader_version`] turns the
/// reading into the version the gates use:
///
/// - `ats_ble_update_needs_usb` in `update_check.rs` shows "Plug in USB"
///   instead of an update button when there is none.
/// - `run_ota` in `update_task.rs` refuses to start without one.
/// - `firmware::ota::send` in odyssey-hub-server receives it as
///   `known_bootloader_floor`. A release whose `requires_bootloader` is above it
///   stages the release's stage2 bootloader first, or is refused when it carries none.
///
/// The marker has no stage2 and is not subject to this gate.
pub(super) const RADIO_OTA_MIN_BOOTLOADER: semver::Version = semver::Version::new(0, 0, 3);

/// The bootloader version `device` reports, or `None` when it reports none or
/// one below [`RADIO_OTA_MIN_BOOTLOADER`].
pub(super) fn radio_ota_bootloader_version(device: &Device) -> Option<semver::Version> {
    let version = semver_of(device.bootloader_version)?;
    (version >= RADIO_OTA_MIN_BOOTLOADER).then_some(version)
}

/// `version` as a `SemVer` value with its prerelease kept, `None` when unknown.
pub(super) fn semver_of(version: FirmwareVersion) -> Option<semver::Version> {
    version.known()?.to_string().parse().ok()
}

struct DeviceUpdate {
    state: FirmwareUpdateState,
    updating: bool,
}

impl Default for DeviceUpdate {
    fn default() -> Self {
        Self {
            state: FirmwareUpdateState::Idle,
            updating: false,
        }
    }
}

#[derive(Default)]
struct BootloaderCache {
    epochs: HashMap<[u8; 6], u64>,
    pending: HashMap<[u8; 6], u64>,
    /// Devices whose last read failed and is tried again.
    failing: HashSet<[u8; 6]>,
    reports: HashMap<[u8; 6], firmware::DfuReport>,
}

impl BootloaderCache {
    fn invalidate(&mut self, uuid: [u8; 6]) {
        *self.epochs.entry(uuid).or_default() += 1;
        self.pending.remove(&uuid);
        self.failing.remove(&uuid);
        self.reports.remove(&uuid);
    }

    fn begin(&mut self, uuid: [u8; 6]) -> Option<u64> {
        if self.reports.contains_key(&uuid) || self.pending.contains_key(&uuid) {
            return None;
        }
        let epoch = *self.epochs.entry(uuid).or_default();
        self.pending.insert(uuid, epoch);
        Some(epoch)
    }

    /// Whether the read that [`Self::begin`] gave `epoch` is still wanted.
    fn is_wanted(&self, uuid: [u8; 6], epoch: u64) -> bool {
        self.pending.get(&uuid) == Some(&epoch)
    }

    /// Notes that a read failed, and returns whether it is still wanted.
    fn fail(&mut self, uuid: [u8; 6], epoch: u64) -> bool {
        let wanted = self.is_wanted(uuid, epoch);
        if wanted {
            self.failing.insert(uuid);
        }
        wanted
    }

    fn finish(&mut self, uuid: [u8; 6], epoch: u64, report: firmware::DfuReport) {
        if self.is_wanted(uuid, epoch) {
            self.pending.remove(&uuid);
            self.failing.remove(&uuid);
            self.reports.insert(uuid, report);
        }
    }
}

/// Firmware update state per device, shared between the tokio update tasks
/// and the views that show it. `generation` counts every change so the UI can
/// redraw only when something moved.
#[derive(Clone)]
pub(crate) struct FirmwareUpdateManager {
    states: Arc<Mutex<HashMap<[u8; 6], DeviceUpdate>>>,
    devices: Arc<Mutex<Vec<Device>>>,
    generation: Arc<AtomicU64>,
    bootloader_cache: Arc<Mutex<BootloaderCache>>,
    bootloader_sessions: Arc<Mutex<HashMap<[u8; 6], bool>>>,
    records: UpdateRecords,
    resume_attempted: Arc<Mutex<HashSet<[u8; 6]>>>,
    client: Arc<Mutex<Option<Client>>>,
    pub(super) dongles: Arc<Mutex<super::dongle_update::DongleUpdates>>,
}

/// Notifies observers whenever the manager's state changed. Views observe it
/// instead of polling the manager themselves.
pub(crate) struct UpdateTicker;

struct ManagerHandle {
    manager: FirmwareUpdateManager,
    ticker: Entity<UpdateTicker>,
}

impl Global for ManagerHandle {}

/// Keeps a device claimed until its update future and final result are gone,
/// including when that future is cancelled before it is first polled.
pub(super) struct UpdateClaim {
    manager: FirmwareUpdateManager,
    uuid: [u8; 6],
}

impl Drop for UpdateClaim {
    fn drop(&mut self) {
        self.manager.release_claim(self.uuid);
    }
}

impl Default for FirmwareUpdateManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Pause before a tracker in update mode is asked again for what a read could not get.
const DFU_REPORT_RETRY: Duration = Duration::from_secs(2);

/// How often the ticker checks whether the manager changed. The update task
/// writes it from another thread.
const STATE_POLL_INTERVAL: Duration = Duration::from_millis(100);

impl FirmwareUpdateManager {
    pub(crate) fn new() -> Self {
        Self {
            states: Arc::new(Mutex::new(HashMap::new())),
            devices: Arc::new(Mutex::new(Vec::new())),
            generation: Arc::new(AtomicU64::new(0)),
            bootloader_cache: Arc::new(Mutex::new(BootloaderCache::default())),
            bootloader_sessions: Arc::new(Mutex::new(HashMap::new())),
            records: UpdateRecords::default(),
            resume_attempted: Arc::new(Mutex::new(HashSet::new())),
            client: Arc::new(Mutex::new(None)),
            dongles: Arc::new(Mutex::new(super::dongle_update::DongleUpdates::default())),
        }
    }

    /// The app-wide manager and its ticker. The first call also starts
    /// mirroring the hub's device list, so an update keeps verifying its device
    /// while no page is open.
    pub(crate) fn global(cx: &mut App) -> (Self, Entity<UpdateTicker>) {
        if let Some(handle) = cx.try_global::<ManagerHandle>() {
            return (handle.manager.clone(), handle.ticker.clone());
        }
        let manager = Self::new();
        if let Some(writer) = cx.try_global::<UiStateWriter>() {
            manager.records.set_writer(writer.clone());
        }
        let loading = manager.clone();
        runtime::spawn(async move {
            let saved = config::ui_state_async().await.into_value();
            loading.records.load(saved.firmware_updates);
            loading.records.load_failed(saved.failed_firmware);
            loading.bump();
            loading.resume_interrupted();
        });
        let ticker = cx.new(|_| UpdateTicker);
        let hub = cx.global::<HubHandle>().0.clone();
        manager.set_client(hub.read(cx).client());
        manager.set_devices(hub.read(cx).devices.clone());
        manager.set_dongle_versions(hub.read(cx).dongles.clone());
        super::dongle_update::watch_dongles(manager.clone());
        let mirror = manager.clone();
        cx.observe(&hub, move |hub, cx| {
            mirror.set_client(hub.read(cx).client());
            mirror.set_devices(hub.read(cx).devices.clone());
            mirror.set_dongle_versions(hub.read(cx).dongles.clone());
        })
        .detach();

        let watched = manager.clone();
        let tick = ticker.clone();
        cx.spawn(async move |cx| {
            let mut seen = watched.generation.load(Ordering::Acquire);
            loop {
                cx.background_executor().timer(STATE_POLL_INTERVAL).await;
                let now = watched.generation.load(Ordering::Acquire);
                if now != seen {
                    seen = now;
                    tick.update(cx, |_, cx| cx.notify());
                }
            }
        })
        .detach();

        cx.set_global(ManagerHandle {
            manager: manager.clone(),
            ticker: ticker.clone(),
        });
        (manager, ticker)
    }

    pub(super) fn set_devices(&self, devices: Vec<Device>) {
        let next: HashMap<_, _> = devices
            .iter()
            .map(|device| (device.uuid, super::update_check::is_in_bootloader(device)))
            .collect();
        let mut sessions = self.bootloader_sessions.lock();
        let mut cache = self.bootloader_cache.lock();
        for (uuid, was_dfu) in sessions.iter() {
            if next.get(uuid) != Some(was_dfu) {
                cache.invalidate(*uuid);
            }
        }
        for uuid in next.keys() {
            if !sessions.contains_key(uuid) {
                cache.invalidate(*uuid);
            }
        }
        *sessions = next;
        drop(cache);
        drop(sessions);
        self.records
            .clear_finished(&devices, |uuid| self.is_updating(uuid));
        *self.devices.lock() = devices;
        self.bump();
        self.resume_interrupted();
    }

    pub(super) fn devices(&self) -> Vec<Device> {
        self.devices.lock().clone()
    }

    pub(super) fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub(super) fn get_state(&self, uuid: [u8; 6]) -> FirmwareUpdateState {
        self.states
            .lock()
            .get(&uuid)
            .map_or(FirmwareUpdateState::Idle, |device| device.state.clone())
    }

    pub(super) fn set_state(&self, uuid: [u8; 6], state: FirmwareUpdateState) {
        self.states.lock().entry(uuid).or_default().state = state;
        self.bump();
    }

    /// What stage2 reports for a device that sits in DFU mode. `None` until a read succeeds,
    /// and for a device that is not in DFU mode. A read that fails is tried again until the
    /// device leaves DFU mode.
    pub(super) fn dfu_report(
        &self,
        device: &Device,
        vid: u16,
        pid: u16,
    ) -> Option<firmware::DfuReport> {
        if !super::update_check::is_in_bootloader(device) {
            return None;
        }
        let uuid = device.uuid;
        let mut cache = self.bootloader_cache.lock();
        if let Some(report) = cache.reports.get(&uuid) {
            return Some(report.clone());
        }
        let epoch = cache.begin(uuid)?;
        drop(cache);
        let manager = self.clone();
        let unit = firmware::UsbUnit {
            uuid,
            vid,
            app_pid: pid,
        };
        runtime::spawn(async move {
            loop {
                // An update reads the report itself, and has the device open.
                if !manager.is_updating(uuid) {
                    match unit.dfu_report().await {
                        Ok(report) => {
                            manager.bootloader_cache.lock().finish(uuid, epoch, report);
                            break;
                        }
                        Err(error) => {
                            tracing::warn!("Could not read update mode of {uuid:02x?}: {error}");
                            if !manager.bootloader_cache.lock().fail(uuid, epoch) {
                                return;
                            }
                            manager.bump();
                        }
                    }
                }
                tokio::time::sleep(DFU_REPORT_RETRY).await;
                if !manager.bootloader_cache.lock().is_wanted(uuid, epoch) {
                    return;
                }
            }
            manager.bump();
        });
        None
    }

    /// Whether the last read of a device in DFU mode failed. It is tried again.
    pub(super) fn dfu_report_fails(&self, uuid: [u8; 6]) -> bool {
        self.bootloader_cache.lock().failing.contains(&uuid)
    }

    pub(super) fn actual_bootloader_version(
        &self,
        device: &Device,
        vid: u16,
        pid: u16,
    ) -> Option<semver::Version> {
        if super::update_check::is_in_bootloader(device) {
            return self.dfu_report(device, vid, pid)?.bootloader;
        }
        semver_of(device.bootloader_version)
    }

    pub(super) fn records(&self) -> &UpdateRecords {
        &self.records
    }

    /// The hub client as of the last device-list change. An update that no click started,
    /// such as a resume, reaches the hub through it.
    pub(super) fn client(&self) -> Option<Client> {
        self.client.lock().clone()
    }

    fn set_client(&self, client: Option<Client>) {
        *self.client.lock() = client;
    }

    /// The units to continue now, without a click: those in stage2 DFU mode with a record
    /// whose update is not running or finished. Each time a unit enters DFU mode it is
    /// returned once. After that only the user's click starts it again.
    fn units_to_resume(&self) -> Vec<Device> {
        let devices = self.devices();
        let in_dfu: HashSet<_> = devices
            .iter()
            .filter(|device| super::update_check::is_in_bootloader(device))
            .map(|device| device.uuid)
            .collect();
        let mut attempted = self.resume_attempted.lock();
        attempted.retain(|uuid| in_dfu.contains(uuid));
        devices
            .into_iter()
            .filter(|device| in_dfu.contains(&device.uuid))
            .filter(|device| {
                self.records.get(device.uuid).is_some()
                    && self.get_state(device.uuid).is_before_update()
                    && attempted.insert(device.uuid)
            })
            .collect()
    }

    pub(super) fn resume_interrupted(&self) {
        for device in self.units_to_resume() {
            let Some((vid, pid, device_type)) = firmware::device_info_from_pid(device.product_id)
            else {
                continue;
            };
            resume_firmware_update(self.clone(), device, device_type.to_owned(), vid, pid);
        }
    }

    /// Availability is computed during render and may already be stale when it
    /// is ready to publish. Never let it overwrite a task's progress or result.
    pub(super) fn set_before_update_state(&self, uuid: [u8; 6], state: FirmwareUpdateState) {
        let mut states = self.states.lock();
        let current = &mut states.entry(uuid).or_default().state;
        // Equal states would bump every render and loop the ticker forever.
        if current.is_before_update() && *current != state {
            *current = state;
            drop(states);
            self.bump();
        }
    }

    /// Claims a device for the lifetime of one update. State and claim change
    /// under one lock, so two clicks cannot start competing transfers.
    pub(super) fn try_claim(&self, uuid: [u8; 6]) -> Option<UpdateClaim> {
        let mut states = self.states.lock();
        let device = states.entry(uuid).or_default();
        if device.updating {
            return None;
        }
        device.updating = true;
        device.state = FirmwareUpdateState::Downloading;
        drop(states);
        self.bump();
        Some(UpdateClaim {
            manager: self.clone(),
            uuid,
        })
    }

    pub(crate) fn is_updating(&self, uuid: [u8; 6]) -> bool {
        self.states
            .lock()
            .get(&uuid)
            .is_some_and(|device| device.updating)
    }

    pub(crate) fn get_visible_updates(&self) -> Vec<[u8; 6]> {
        let states = self.states.lock();
        let mut uuids: Vec<_> = states
            .iter()
            .filter_map(|(uuid, device)| {
                (device.updating
                    || matches!(
                        &device.state,
                        FirmwareUpdateState::Failed(_) | FirmwareUpdateState::Complete
                    ))
                .then_some(*uuid)
            })
            .collect();
        uuids.sort_unstable();
        uuids
    }

    pub(super) fn dismiss_result(&self, uuid: [u8; 6]) {
        let mut states = self.states.lock();
        let Some(device) = states.get_mut(&uuid) else {
            return;
        };
        if device.updating
            || !matches!(
                &device.state,
                FirmwareUpdateState::Failed(_) | FirmwareUpdateState::Complete
            )
        {
            return;
        }
        device.state = FirmwareUpdateState::Idle;
        drop(states);
        self.bump();
    }

    pub(super) fn retry_failed(&self, uuid: [u8; 6]) {
        let mut states = self.states.lock();
        let Some(device) = states.get_mut(&uuid) else {
            return;
        };
        if device.updating || !matches!(&device.state, FirmwareUpdateState::Failed(_)) {
            return;
        }
        device.state = FirmwareUpdateState::Idle;
        drop(states);
        self.bump();
    }

    fn release_claim(&self, uuid: [u8; 6]) {
        let mut states = self.states.lock();
        if let Some(device) = states.get_mut(&uuid) {
            if !matches!(
                &device.state,
                FirmwareUpdateState::Failed(_) | FirmwareUpdateState::Complete
            ) {
                device.state = FirmwareUpdateState::Idle;
            }
            device.updating = false;
        }
        drop(states);
        self.bump();
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{
        DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
    };

    use super::*;

    fn device_reporting(bootloader_version: &str) -> Device {
        Device {
            uuid: [4; 6],
            transport: Transport::UsbMux,
            control: false,
            dfu: DfuMode::None,
            auto_transport: false,
            availability: DeviceAvailability::default(),
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [1, 2, 3],
            events_transport: EventsTransport::Bluetooth,
            events_connected: false,
            product_id: 0x5211,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: bootloader_version.parse().unwrap_or_default(),
            gate: DeviceGate::None,
        }
    }

    #[test]
    fn bluetooth_gate_follows_the_reported_bootloader() {
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.0")),
            None
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.2")),
            None
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.3")),
            Some(RADIO_OTA_MIN_BOOTLOADER)
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.6")),
            Some(semver::Version::new(0, 0, 6))
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("1.0.3")),
            Some(semver::Version::new(1, 0, 3))
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.4-dev+g0123456789ab"))
                .map(|v| v.to_string()),
            Some("0.0.4-dev+g0123456789ab".into())
        );
        assert_eq!(
            radio_ota_bootloader_version(&device_reporting("0.0.3-dev")),
            None
        );
    }

    #[test]
    fn retry_preserves_active_transfer_and_resets_only_failure() {
        let manager = FirmwareUpdateManager::new();
        let uuid = [3; 6];
        let claim = manager.try_claim(uuid).unwrap();
        assert_eq!(manager.get_visible_updates(), vec![uuid]);
        manager.set_state(uuid, FirmwareUpdateState::Failed("USB lost".into()));
        manager.retry_failed(uuid);
        assert!(matches!(
            manager.get_state(uuid),
            FirmwareUpdateState::Failed(_)
        ));
        manager.dismiss_result(uuid);
        assert!(matches!(
            manager.get_state(uuid),
            FirmwareUpdateState::Failed(_)
        ));
        drop(claim);
        assert_eq!(manager.get_visible_updates(), vec![uuid]);
        manager.retry_failed(uuid);
        assert_eq!(manager.get_state(uuid), FirmwareUpdateState::Idle);
        assert_eq!(manager.get_visible_updates(), Vec::<[u8; 6]>::new());
        manager.set_state(uuid, FirmwareUpdateState::Complete);
        manager.retry_failed(uuid);
        assert_eq!(manager.get_state(uuid), FirmwareUpdateState::Complete);
        assert_eq!(manager.get_visible_updates(), vec![uuid]);
        manager.dismiss_result(uuid);
        assert_eq!(manager.get_visible_updates(), Vec::<[u8; 6]>::new());
    }

    #[test]
    fn stale_availability_cannot_replace_update_progress_or_failure() {
        let manager = FirmwareUpdateManager::new();
        let uuid = [1; 6];
        let claim = manager.try_claim(uuid).expect("the device is idle");
        manager.set_before_update_state(uuid, FirmwareUpdateState::Idle);
        assert_eq!(manager.get_state(uuid), FirmwareUpdateState::Downloading);
        manager.set_state(
            uuid,
            FirmwareUpdateState::Failed("The update stopped unexpectedly. Try again.".into()),
        );
        manager.set_before_update_state(uuid, FirmwareUpdateState::Idle);
        assert_eq!(
            manager.get_state(uuid),
            FirmwareUpdateState::Failed("The update stopped unexpectedly. Try again.".into())
        );
        assert!(manager.try_claim(uuid).is_none());
        drop(claim);
        assert!(manager.try_claim(uuid).is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancelling_an_unpolled_update_releases_its_claim() {
        let manager = FirmwareUpdateManager::new();
        let uuid = [2; 6];
        let claim = manager.try_claim(uuid).expect("the device is idle");
        let task = tokio::spawn(async move {
            let _claim = claim;
            std::future::pending::<()>().await;
        });
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!manager.is_updating(uuid));
        assert!(manager.try_claim(uuid).is_some());
    }

    #[test]
    fn stale_dfu_read_cannot_fill_reconnected_session_cache() {
        let uuid = [9; 6];
        let mut cache = BootloaderCache::default();
        let old_epoch = cache.begin(uuid).expect("first session starts read");
        cache.invalidate(uuid);
        let new_epoch = cache
            .begin(uuid)
            .expect("new DFU session starts a fresh read");

        let report = |bootloader| firmware::DfuReport {
            bootloader: Some(bootloader),
            ..firmware::DfuReport::default()
        };
        cache.finish(uuid, old_epoch, report(semver::Version::new(1, 0, 0)));
        assert_eq!(cache.reports.get(&uuid), None);
        cache.finish(uuid, new_epoch, report(semver::Version::new(0, 0, 6)));
        assert_eq!(
            cache.reports.get(&uuid),
            Some(&report(semver::Version::new(0, 0, 6)))
        );
    }

    #[test]
    fn a_failed_dfu_read_is_tried_again_until_the_device_leaves() {
        let uuid = [9; 6];
        let mut cache = BootloaderCache::default();
        let epoch = cache.begin(uuid).expect("starts the read");
        assert!(cache.fail(uuid, epoch), "the read goes on");
        assert!(cache.failing.contains(&uuid));
        assert_eq!(cache.begin(uuid), None, "by the same task");
        cache.finish(uuid, epoch, firmware::DfuReport::default());
        assert!(cache.reports.contains_key(&uuid) && cache.failing.is_empty());

        cache.invalidate(uuid);
        let epoch = cache.begin(uuid).expect("reads the new session");
        cache.invalidate(uuid);
        assert!(!cache.fail(uuid, epoch));
        assert!(cache.failing.is_empty());
    }

    fn dfu_device(uuid: u8) -> Device {
        Device {
            dfu: DfuMode::Bootloader,
            ..device_reporting_with_uuid(uuid)
        }
    }

    fn device_reporting_with_uuid(uuid: u8) -> Device {
        Device {
            uuid: [uuid; 6],
            transport: Transport::Usb,
            ..device_reporting("")
        }
    }

    #[test]
    fn a_unit_in_dfu_with_a_record_resumes_once_per_appearance() {
        let manager = FirmwareUpdateManager::new();
        manager.records().begin([1; 6], "0.3.0");
        manager.devices.lock().extend([
            dfu_device(1),
            dfu_device(2),
            device_reporting_with_uuid(3),
        ]);
        manager.records().begin([3; 6], "0.3.0");

        let resumed = |manager: &FirmwareUpdateManager| -> Vec<[u8; 6]> {
            manager.units_to_resume().iter().map(|d| d.uuid).collect()
        };
        // Unit 2 has no record and unit 3 runs its application.
        assert_eq!(resumed(&manager), vec![[1; 6]]);
        assert_eq!(resumed(&manager), Vec::<[u8; 6]>::new());

        // Leaving DFU mode and coming back is a new appearance.
        manager
            .devices
            .lock()
            .retain(|device| device.uuid != [1; 6]);
        assert_eq!(resumed(&manager), Vec::<[u8; 6]>::new());
        manager.devices.lock().push(dfu_device(1));
        assert_eq!(resumed(&manager), vec![[1; 6]]);
    }

    #[test]
    fn a_unit_whose_update_failed_or_runs_waits_for_the_user() {
        let manager = FirmwareUpdateManager::new();
        manager.records().begin([1; 6], "0.3.0");
        manager.devices.lock().push(dfu_device(1));
        manager.set_state([1; 6], FirmwareUpdateState::Failed("USB lost".into()));
        assert_eq!(manager.units_to_resume(), Vec::<Device>::new());
        manager.retry_failed([1; 6]);
        assert_eq!(manager.units_to_resume().len(), 1);
    }
}
