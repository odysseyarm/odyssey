use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::DisplayId;
use nalgebra::{Matrix3, Point3, UnitQuaternion};
use odyssey_autocalib::session::{corrections, load_calibration, save_calibration};
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_hub_common::config::{self, MonitorKey};
use odyssey_hub_server::lock_calibrations_blocking;

use super::{undo_save, write_calibration};
use crate::components::screen_picker::MonitorInfo;
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::kind::DisplayKind;

const SCREEN: ScreenId = ScreenId::new(0);

fn monitor() -> MonitorInfo {
    MonitorInfo {
        id: DisplayId::new(1),
        key: MonitorKey {
            name: Some("Save regression".into()),
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        },
        physical: None,
        primary: true,
        os_name: None,
        identity: None,
        device_path: None,
    }
}

fn calibration(scale: f32) -> ScreenCalibration<f32> {
    ScreenCalibration {
        marker_power: odyssey_common::MarkerPower::default(),
        surface: None,
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::new(scale, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 1.0),
        object_points: [Point3::new(0.2, 0.3, 0.0); 6],
    }
}

async fn save_scenarios() {
    let dir = config::screens_dir().expect("simulation provides a screens directory");
    let original = calibration(0.5);
    save_calibration(&dir, SCREEN, &original).expect("initial calibration is valid");
    let writer = UiStateWriter::start();

    let hub = tokio::task::spawn_blocking(lock_calibrations_blocking)
        .await
        .expect("the hub's lock is free");
    let mut write = std::pin::pin!(write_calibration(
        calibration(2.0),
        SCREEN,
        Some((monitor(), DisplayKind::Flat)),
        writer.clone(),
    ));
    tokio::time::timeout(Duration::from_millis(100), &mut write)
        .await
        .expect_err("it waits while the hub corrects a calibration");
    drop(hub);
    let written = write.await.expect("a valid calibration saves");
    assert_eq!(
        load_calibration(&dir, SCREEN)
            .expect("saved calibration is readable")
            .homography,
        calibration(2.0).homography
    );
    assert!(written.path.contains(&dir.display().to_string()));
    let state = config::ui_state_async().await.into_value();
    assert_eq!(written.ui_state.as_ref(), Some(&state));
    assert_eq!(state.calibration_screens, [monitor().link(SCREEN)]);
    assert_eq!(state.display_kind(&monitor().key), Some(DisplayKind::Flat));

    let invalid = ScreenCalibration {
        marker_power: odyssey_common::MarkerPower::default(),
        homography: Matrix3::zeros(),
        ..calibration(1.0)
    };
    write_calibration(invalid, SCREEN, None, writer.clone())
        .await
        .expect_err("an invalid calibration is rejected");
    assert_eq!(
        load_calibration(&dir, SCREEN)
            .expect("a failed save keeps the readable calibration")
            .homography,
        calibration(2.0).homography
    );

    let kept = corrections(&dir, SCREEN).expect("the history is readable");
    assert_eq!(
        kept.len(),
        1,
        "only a saved calibration adds to the history"
    );
    assert_eq!(kept[0].previous, original);
    let state = undo_save(written.replaced.expect("the original was kept"), writer)
        .await
        .expect("the original comes back");
    assert_eq!(
        load_calibration(&dir, SCREEN).expect("the original is readable"),
        original
    );
    assert_eq!(
        corrections(&dir, SCREEN).expect("the history is readable"),
        []
    );
    assert_eq!(state, Some(config::ui_state_async().await.into_value()));
    let state = state.expect("the display is forgotten");
    assert_eq!(state.calibration_screens, []);
    assert_eq!(state.display_kind(&monitor().key), None);
}

#[test]
fn saving_replaces_a_screen_and_a_rejected_calibration_keeps_it() {
    const ROOT_ENV: &str = "ODYSSEY_CALIBRATION_SAVE_TEST_ROOT";
    if let Some(root) = std::env::var_os(ROOT_ENV) {
        config::set_simulation_config_root(root.into()).unwrap();
        crate::runtime::start().unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(save_scenarios());
        return;
    }

    // The simulated config root is process-global, so the scenario runs in a
    // child process that sets it before anything reads the config.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("odyssey-save-{}-{stamp}", std::process::id()));
    let test = concat!(
        module_path!(),
        "::saving_replaces_a_screen_and_a_rejected_calibration_keeps_it"
    );
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test.split_once("::").unwrap().1, "--nocapture"])
        .env(ROOT_ENV, &root)
        .status()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(status.success(), "isolated calibration save test failed");
}
