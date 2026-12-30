use super::*;
use crate::accessory::{AccessoryRadio, AccessoryType};

#[test]
fn saving_for_one_tracker_keeps_the_others_and_refuses_an_invalid_file() {
    let directory = tempfile::tempdir().unwrap();
    // The folder is missing on the first start.
    let path = directory
        .path()
        .join("odyssey")
        .join("device_shot_delays.json");
    let saved = || {
        let contents = std::fs::read_to_string(&path).unwrap();
        json5::from_str::<HexKeyMapN<u16, 6>>(&contents).unwrap().0
    };

    save_tracker_entry(&path, [1; 6], Some(5_u16)).unwrap();
    save_tracker_entry(&path, [2; 6], Some(7_u16)).unwrap();
    save_tracker_entry(&path, [1; 6], Some(9_u16)).unwrap();
    assert_eq!(saved(), HashMap::from([([1; 6], 9), ([2; 6], 7)]));
    save_tracker_entry::<u16>(&path, [1; 6], None).unwrap();
    assert_eq!(saved(), HashMap::from([([2; 6], 7)]));

    for invalid in ["", "{ '0x010101010101': 5"] {
        std::fs::write(&path, invalid).unwrap();
        save_tracker_entry(&path, [1; 6], Some(5_u16))
            .expect_err("an invalid file must not be replaced");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
}

#[test]
fn saving_accessories_refuses_to_replace_a_file_it_cannot_read() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("accessory_map.json");
    replace_accessory_map(&path, "{}").unwrap();
    replace_accessory_map(&path, "{}").unwrap();
    let damaged = "{ '0x010101010101': {";
    std::fs::write(&path, damaged).unwrap();
    replace_accessory_map(&path, "{}").expect_err("the damaged file may be repaired");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
}

#[test]
fn only_a_missing_file_counts_as_nothing_saved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let load = |path: &Path| block_on(load_file(path.to_owned(), parse::<u16>));

    assert!(matches!(
        load(&path),
        ConfigLoadResult::NotFoundUsingDefault
    ));
    std::fs::write(&path, "7 // by hand").unwrap();
    assert!(matches!(load(&path), ConfigLoadResult::Success(7)));
    std::fs::write(&path, "{").unwrap();
    // A folder in place of the file can't be read on any platform.
    for unreadable in [path.as_path(), directory.path()] {
        let reported = load(unreadable).unreadable(ConfigFile::Zeros).unwrap();
        assert_eq!(reported.path, unreadable);
        assert_ne!(reported.reason.to_string(), "");
    }
}

/// Only a new file helps with a damaged one. One that can't be opened may be fine.
#[test]
fn a_damaged_file_is_told_apart_from_one_without_access() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let reason = |path: &Path| {
        let loaded = block_on(load_file(path.to_owned(), parse::<u16>));
        loaded.unreadable(ConfigFile::Zeros).unwrap().reason
    };
    for damaged in [&b""[..], b"{", b"\xff\xfe"] {
        std::fs::write(&path, damaged).unwrap();
        assert!(matches!(reason(&path), UnreadableReason::Damaged(_)));
    }
    assert!(matches!(
        reason(directory.path()),
        UnreadableReason::NoAccess(_)
    ));
}

#[test]
fn what_is_wrong_with_a_file_fits_on_one_line() {
    assert_eq!(
        parse_ui_state("{ tray_notice_seen: true,\n  7 }").unwrap_err(),
        "Line 2, column 3: expected identifier or string"
    );
    let wrong_type = parse_ui_state("{ tray_notice_seen: 'yes' }").unwrap_err();
    assert!(wrong_type.contains("expected a boolean"), "{wrong_type}");
    assert_eq!(wrong_type.lines().count(), 1);
}

#[test]
fn a_damaged_file_is_kept_and_settings_can_be_saved_again() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    let seen = |state: &mut UiState| state.tray_notice_seen = true;
    for (damaged, name) in [
        ("{ first", "ui_state.damaged-1.json"),
        ("{ second", "ui_state.damaged-2.json"),
    ] {
        std::fs::write(&path, damaged).unwrap();
        update_ui_state_at(&path, seen).expect_err("the damaged file may be repaired");
        let aside = block_on(set_aside(&path)).unwrap().unwrap();
        assert_eq!(aside, directory.path().join(name));
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged);
        update_ui_state_at(&path, seen).unwrap();
    }
    std::fs::remove_file(&path).unwrap();
    assert_eq!(block_on(set_aside(&path)).unwrap(), None);
}

/// People go back from a Nightly to a release, and to the Nightly again.
#[test]
fn choices_of_a_newer_version_survive_an_older_one() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    let newer = r#"{"tray_notice_seen":false,"new_choice":{"on":true,"count":-3,"scale":0.5,"names":["a",null]}}"#;
    std::fs::write(&path, newer).unwrap();
    update_ui_state_at(&path, |state| state.tray_notice_seen = true).unwrap();
    let read = |contents: &str| serde_json::from_str::<serde_json::Value>(contents).unwrap();
    let saved = read(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(saved["new_choice"], read(newer)["new_choice"]);
    assert_eq!(saved["tray_notice_seen"], true);
}

/// The hub goes on with the accessories it saved without reading them again.
#[test]
fn saved_accessories_are_read_back_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("accessory_map.json");
    let magazine = AccessoryInfo {
        assignment: std::num::NonZeroU64::new((1 << 48) - 1),
        ..AccessoryInfo::with_defaults("\"Mag\" 1", AccessoryType::DryFireMag)
    };
    let board = AccessoryInfo {
        screen_id: ScreenId::all().last(),
        radio: AccessoryRadio::Dongle { id: "A1".into() },
        ..AccessoryInfo::with_defaults("Marker", AccessoryType::MarkerControlBoard)
    };
    let accessories = HexKeyMapN(HashMap::from([([1; 6], magazine), ([0xff; 6], board)]));
    replace_accessory_map(&path, &json5::to_string(&accessories).unwrap()).unwrap();
    let saved = saved_entries::<AccessoryInfo>(&path).unwrap();
    assert_eq!(saved.0, accessories.0);
}

#[test]
fn saving_for_several_trackers_at_once_keeps_every_entry() {
    const TRACKERS: u8 = 16;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("device_shot_delays.json");
    let barrier = std::sync::Barrier::new(usize::from(TRACKERS));
    std::thread::scope(|scope| {
        for id in 0..TRACKERS {
            let (path, barrier) = (&path, &barrier);
            scope.spawn(move || {
                barrier.wait();
                save_tracker_entry(path, [id; 6], Some(u16::from(id))).unwrap();
            });
        }
    });
    let contents = std::fs::read_to_string(&path).unwrap();
    let HexKeyMapN(saved) = json5::from_str::<HexKeyMapN<u16, 6>>(&contents).unwrap();
    let expected = (0..TRACKERS).map(|id| ([id; 6], u16::from(id))).collect();
    assert_eq!(saved, expected);
}

fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

fn key() -> MonitorKey {
    MonitorKey {
        name: Some("DELL U2723QE".into()),
        x: -2560,
        y: 0,
        width: 2560,
        height: 1440,
    }
}

#[test]
fn ui_state_round_trips_through_disk() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nested").join("ui_state.json");
    let mut screen_groups = ScreenGroups::default();
    let screens = CalibratedScreens::new(vec![(ScreenId::new(0), MarkerPower::High)], Vec::new());
    screen_groups.keep_up(&screens);
    let group = screen_groups.start().unwrap();
    screen_groups
        .set_exposure(
            group,
            ScreenExposurePreset {
                exposure_us: 200,
                gain: 4,
            },
            &screens,
        )
        .unwrap();
    let mut tracker = TrackerGroups::new([7; 6]);
    tracker.group = Some(group);
    screen_groups.set_tracker(tracker);
    let state = UiState {
        selected_monitor: Some(key()),
        calibration_screens: vec![MonitorScreen {
            monitor: key(),
            screen_id: ScreenId::new(3),
            display: Some("DP-1".into()),
            identity: Some("edid".into()),
            device_path: Some("path".into()),
        }],
        display_kinds: vec![MonitorDisplayKind {
            monitor: key(),
            kind: DisplayKind::Projector,
        }],
        prefer_camera_size: true,
        reduce_motion: Some(true),
        tray_notice_seen: true,
        game_screens: BTreeMap::from([("game".into(), ScreenId::new(3))]),
        firmware_updates: vec![FirmwareUpdateRecord {
            uuid: [7; 6],
            app_version: "0.1.2".into(),
            written: vec![UpdateImage::Bootloader],
        }],
        failed_firmware: vec![FailedFirmware {
            uuid: [7; 6],
            app_version: "0.1.3".into(),
            reason: FirmwareFailure::MotionSensor,
        }],
        screen_groups,
        power_groups: Vec::new(),
        other: serde_json::Map::from_iter([("newer".into(), 1.into())]),
    };

    block_on(async {
        save_ui_state_to(&path, &state).unwrap();
        match load_ui_state_from(path.clone()).await {
            ConfigLoadResult::Success(loaded) => assert_eq!(loaded, state),
            other => panic!("expected Success, got {other:?}"),
        }
    });
}

#[test]
fn ui_state_ignores_the_removed_radio_ota_proofs() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    std::fs::write(
        &path,
        r#"{"prefer_camera_size":true,"radio_ota_bootloader_proofs":{"010203040506":{"app_version":"1.2.3","bootloader_version":"0.2.0"}}}"#,
    )
    .unwrap();

    match block_on(load_ui_state_from(path)) {
        ConfigLoadResult::Success(loaded) => assert!(loaded.prefer_camera_size),
        other => panic!("expected Success, got {other:?}"),
    }
}

#[test]
fn ui_state_moves_power_groups_to_named_groups_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    std::fs::write(
        &path,
        r#"{"screen_groups":[{"uuid":[7,7,7,7,7,7],"active":"high","low":null,"high":{"exposure_us":200,"gain":4},"exposure":"auto"}]}"#,
    )
    .unwrap();
    let state = update_ui_state_at(&path, |state| state.tray_notice_seen = true).unwrap();
    let tracker = state.screen_groups.tracker([7; 6]).unwrap();
    assert_eq!(tracker.exposure, ExposureMode::Auto);
    let group = state.screen_groups.start();
    let exposure = state
        .screen_groups
        .resolved(&CalibratedScreens::default())
        .iter()
        .find(|saved| Some(saved.id) == group)
        .and_then(|saved| saved.exposure);
    let high = ScreenExposurePreset {
        exposure_us: 200,
        gain: 4,
    };
    assert_eq!(exposure, Some(high));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved.get("screen_groups").is_none());
    assert!(saved.get("named_screen_groups").is_some());
    assert_eq!(update_ui_state_at(&path, |_| {}).unwrap(), state);
}

#[test]
fn ui_state_missing_file_uses_default() {
    let directory = tempfile::tempdir().unwrap();
    let result = block_on(load_ui_state_from(directory.path().join("ui_state.json")));
    assert!(matches!(result, ConfigLoadResult::NotFoundUsingDefault));
    assert_eq!(result.into_value(), UiState::default());
}

#[test]
fn ui_state_corrupt_file_falls_back_to_default() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    std::fs::write(&path, "{ selected_monitor: [oops").unwrap();

    let result = block_on(load_ui_state_from(path));
    assert!(result.unreadable(ConfigFile::UiState).is_some());
    assert_eq!(result.into_value(), UiState::default());
}

#[test]
fn ui_state_edits_preserve_other_fields_and_refuse_corrupt_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    let first = update_ui_state_at(&path, |state| {
        state.selected_monitor = Some(key());
    })
    .unwrap();
    let second = update_ui_state_at(&path, |state| {
        state.prefer_camera_size = true;
        state.remember_calibration_screen(link(key(), 2));
    })
    .unwrap();
    assert_eq!(second.selected_monitor, first.selected_monitor);
    assert_eq!(screen_of(&second, &key()), Some(2));
    assert!(second.prefer_camera_size);

    let invalid = "{ selected_monitor: [oops";
    std::fs::write(&path, invalid).unwrap();
    update_ui_state_at(&path, |state| state.prefer_camera_size = false)
        .expect_err("corrupt state must not be overwritten");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
}

#[test]
fn an_edit_that_panics_changes_nothing_and_later_ones_are_saved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    let before = update_ui_state_at(&path, |state| state.tray_notice_seen = true).unwrap();
    std::thread::scope(|scope| {
        let edit = scope.spawn(|| update_ui_state_at(&path, |_| panic!("a broken edit")));
        edit.join().unwrap_err();
    });
    assert_eq!(update_ui_state_at(&path, |_| {}).unwrap(), before);
}

#[test]
fn concurrent_ui_state_edits_do_not_replace_unrelated_fields() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ui_state.json");
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            update_ui_state_at(&path, |state| state.selected_monitor = Some(key())).unwrap();
        });
        scope.spawn(|| {
            barrier.wait();
            update_ui_state_at(&path, |state| state.prefer_camera_size = true).unwrap();
        });
    });
    let saved: UiState = json5::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved.selected_monitor, Some(key()));
    assert!(saved.prefer_camera_size);
}

#[test]
fn ui_state_tolerates_missing_and_unknown_fields() {
    // Screens that shared a group before groups were saved stay together.
    let expected = UiState {
        screen_groups: ScreenGroups::from_older_file(),
        ..UiState::default()
    };
    assert_eq!(json5::from_str::<UiState>("{}").unwrap(), expected);
    let state: UiState = json5::from_str(r#"{ "from_a_newer_version": 3 }"#).unwrap();
    let other = serde_json::Map::from_iter([("from_a_newer_version".into(), 3.into())]);
    assert_eq!(state, UiState { other, ..expected });
}

fn other_key() -> MonitorKey {
    MonitorKey {
        x: 0,
        name: Some("LG 27GP950".into()),
        ..key()
    }
}

fn link(monitor: MonitorKey, screen_id: u8) -> MonitorScreen {
    MonitorScreen {
        monitor,
        screen_id: ScreenId::new(screen_id),
        display: None,
        identity: None,
        device_path: None,
    }
}

fn screen_of(state: &UiState, monitor: &MonitorKey) -> Option<u8> {
    state
        .calibration_screens
        .iter()
        .find(|link| &link.monitor == monitor)
        .map(|link| link.screen_id.get())
}

#[test]
fn remembered_screen_is_per_monitor_and_replaced_on_recalibration() {
    let mut state = UiState::default();

    state.remember_calibration_screen(link(key(), 2));
    state.remember_calibration_screen(link(other_key(), 4));
    assert_eq!(screen_of(&state, &key()), Some(2));
    assert_eq!(screen_of(&state, &other_key()), Some(4));

    state.remember_calibration_screen(link(key(), 1));
    assert_eq!(screen_of(&state, &key()), Some(1));
    assert_eq!(state.calibration_screens.len(), 2);
}

#[test]
fn saving_over_a_screen_takes_it_from_the_monitor_that_had_it() {
    let mut state = UiState::default();
    state.remember_calibration_screen(link(key(), 2));
    state.remember_calibration_screen(link(other_key(), 2));
    assert_eq!(screen_of(&state, &key()), None);
    assert_eq!(screen_of(&state, &other_key()), Some(2));
}

#[test]
fn monitors_in_one_place_each_keep_their_link() {
    let on = |connector: &str, screen_id| MonitorScreen {
        display: Some(connector.into()),
        ..link(key(), screen_id)
    };
    let mut state = UiState::default();
    state.remember_calibration_screen(link(key(), 0));
    state.remember_calibration_screen(on("DP-1", 1));
    assert_eq!(state.calibration_screens, [on("DP-1", 1)]);
    state.remember_calibration_screen(on("DP-2", 2));
    assert_eq!(state.calibration_screens, [on("DP-1", 1), on("DP-2", 2)]);
    state.remember_calibration_screen(on("DP-1", 3));
    assert_eq!(state.calibration_screens, [on("DP-2", 2), on("DP-1", 3)]);
}

#[test]
fn firmware_update_record_is_per_unit_replaced_forgotten_and_loads_when_absent() {
    let record = |uuid: u8, written: &[UpdateImage]| FirmwareUpdateRecord {
        uuid: [uuid; 6],
        app_version: "0.1.2".into(),
        written: written.to_vec(),
    };
    let mut state = UiState::default();
    state.remember_firmware_update(record(1, &[]));
    state.remember_firmware_update(record(2, &[]));
    state.remember_firmware_update(record(1, &[UpdateImage::NetCore]));
    assert_eq!(state.firmware_updates.len(), 2);
    assert_eq!(
        state.firmware_update([1; 6]),
        Some(&record(1, &[UpdateImage::NetCore]))
    );
    let reloaded: UiState = json5::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(reloaded, state);
    state.forget_firmware_update([1; 6]);
    assert_eq!(state.firmware_update([1; 6]), None);
    assert_eq!(state.firmware_update([2; 6]), Some(&record(2, &[])));
    assert_eq!(
        json5::from_str::<UiState>(r#"{ "prefer_camera_size": true }"#)
            .unwrap()
            .firmware_updates,
        []
    );
}

#[test]
fn display_kind_is_remembered_per_monitor_and_replaced() {
    let mut state = UiState::default();
    assert_eq!(state.display_kind(&key()), None);
    state.remember_display_kind(key(), DisplayKind::Projector);
    state.remember_display_kind(other_key(), DisplayKind::Flat);
    assert_eq!(state.display_kind(&key()), Some(DisplayKind::Projector));
    assert_eq!(state.display_kind(&other_key()), Some(DisplayKind::Flat));
    state.remember_display_kind(key(), DisplayKind::Flat);
    assert_eq!(state.display_kind(&key()), Some(DisplayKind::Flat));
    assert_eq!(state.display_kinds.len(), 2);
}

#[test]
fn display_kind_is_written_in_plain_words() {
    let json = serde_json::to_string(&DisplayKind::Projector).unwrap();
    assert_eq!(json, "\"projector\"");
    assert_eq!(
        json5::from_str::<DisplayKind>("\"flat\"").unwrap(),
        DisplayKind::Flat
    );
}

#[test]
fn ui_state_written_before_screens_existed_still_loads() {
    let state: UiState = json5::from_str(
        r#"{ "selected_monitor": { "name": null, "x": 0, "y": 0, "width": 1920, "height": 1080 } }"#,
    )
    .unwrap();
    assert!(state.selected_monitor.is_some());
    assert_eq!(state.calibration_screens, vec![]);
    assert_eq!(state.display_kinds, vec![]);
}

#[test]
fn a_zero_is_read_whatever_is_saved_about_how_it_was_taken() {
    type Zero = SavedZero<[u8; 2]>;
    let offset = nalgebra::Isometry3::from_parts(
        nalgebra::Translation3::new(0.0, -0.0635, 0.1),
        nalgebra::UnitQuaternion::from_euler_angles(0.1, 0.2, 0.3),
    );
    let read = |json: &str| json5::from_str::<Zero>(json).unwrap();
    let write = |taken| json5::to_string(&SavedZero { offset, taken }).unwrap();

    let earlier = json5::to_string(&offset).unwrap();
    assert_eq!(write(None), earlier);
    let taken = None;
    assert_eq!(read(&earlier), SavedZero { offset, taken });
    let another = json5::to_string(&SavedZero {
        offset,
        taken: Some("in another form"),
    });
    assert_eq!(read(&another.unwrap()), SavedZero { offset, taken });

    let taken = Some([1, 2]);
    assert_eq!(read(&write(taken)), SavedZero { offset, taken });
    let earlier: nalgebra::Isometry3<f32> = json5::from_str(&write(taken)).unwrap();
    assert_eq!(earlier, offset, "an earlier version reads the zero");
}
