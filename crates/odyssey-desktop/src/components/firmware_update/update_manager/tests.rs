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
    manager
        .devices
        .lock()
        .extend([dfu_device(1), dfu_device(2), device_reporting_with_uuid(3)]);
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

#[gpui::test]
fn only_an_update_that_runs_counts_as_running(cx: &mut gpui::TestAppContext) {
    let nothing = (Vec::new(), false);
    assert_eq!(cx.update(|cx| FirmwareUpdateManager::running(cx)), nothing);
    let manager = FirmwareUpdateManager::new();
    cx.update(|cx| {
        let ticker = cx.new(|_| UpdateTicker);
        cx.set_global(ManagerHandle {
            manager: manager.clone(),
            ticker,
        });
    });
    let claim = manager.try_claim([4; 6]).expect("nothing else updates it");
    let updating = (vec![[4; 6]], false);
    assert_eq!(cx.update(|cx| FirmwareUpdateManager::running(cx)), updating);
    // The result stays on the page after that.
    manager.set_state([4; 6], FirmwareUpdateState::Complete);
    drop(claim);
    assert_eq!(cx.update(|cx| FirmwareUpdateManager::running(cx)), nothing);
}
