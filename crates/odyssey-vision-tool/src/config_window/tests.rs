use arrayvec::ArrayVec;

use super::*;

fn window() -> (ConfigWindow, tokio::runtime::Runtime) {
    // Only the tests that need a device drive this runtime. No USB scan is performed.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let runner = Arc::new(Mutex::new(MotRunner::new(ArrayVec::default())));
    let mut window = ConfigWindow::new(
        runner,
        runtime.handle().clone(),
        egui::Context::default(),
        false,
    );
    window.operation = None;
    (window, runtime)
}

fn settings(impact_threshold: u8) -> LoadedSettings {
    let mut general = GeneralSettingsForm::default();
    general.settings.impact_threshold = impact_threshold;
    LoadedSettings {
        general,
        sensors: SensorSettings::Unsupported,
    }
}

#[test]
fn hidden_event_pump_rejects_stale_reload_without_touching_tracker() {
    let (mut window, _runtime) = window();
    window.connection_attempt = 2;
    window.operation = Some(Operation::Reload);
    let original = window.runner.lock().general_config.impact_threshold;
    window.sender.send(Event::Completed {
        attempt: 1,
        result: OperationResult::Reloaded(Box::new(settings(17))),
    });
    window.poll_events();
    assert_eq!(window.config_revision(), 0);
    assert_eq!(
        window.runner.lock().general_config.impact_threshold,
        original
    );
    assert!(window.busy());

    window.sender.send(Event::Completed {
        attempt: 2,
        result: OperationResult::Reloaded(Box::new(settings(17))),
    });
    window.poll_events();
    assert!(!window.busy());
    assert_eq!(window.config_revision(), 1);
    assert_eq!(window.device_revision(), 0);
    assert_eq!(window.general.settings.impact_threshold, 17);
    assert_eq!(window.runner.lock().general_config.impact_threshold, 17);
}

#[test]
fn another_tracker_starts_without_the_last_ones_state() {
    let (mut window, _runtime) = window();
    let connect = |window: &mut ConfigWindow, tracker: u8| {
        let mut settings = settings(17);
        settings.general.device_uuid = [tracker; 6];
        window.install_tracker(settings);
        let runner = window.runner.lock();
        let state = &runner.state;
        (
            (state.fv_zero_offset, state.orientation),
            (state.fv_aimpoint, state.distance),
            runner.wfnf_realign,
        )
    };
    let turned = nalgebra::Rotation3::from_euler_angles(0.1, 0.2, 0.0);
    let zero = nalgebra::Isometry3::from_parts(nalgebra::Vector3::zeros().into(), turned.into());
    let used = ((zero, turned), (nalgebra::Point2::new(0.3, 0.6), 2.5));
    let new = <((nalgebra::Isometry3<f32>, _), (nalgebra::Point2<f32>, f32))>::default();
    connect(&mut window, 1);
    for (tracker, (pose, aim)) in [(1, used), (2, new), (1, new)] {
        let mut runner = window.runner.lock();
        let state = &mut runner.state;
        (
            (state.fv_zero_offset, state.orientation),
            (state.fv_aimpoint, state.distance),
        ) = used;
        runner.wfnf_realign = false;
        drop(runner);
        // The stored settings replaced the realigned ones, also for the same tracker.
        assert_eq!(
            connect(&mut window, tracker),
            (pose, aim, true),
            "{tracker}"
        );
    }
}

#[test]
fn a_disconnected_tracker_leaves_nothing_to_download() {
    let (mut window, _runtime) = window();
    let mut settings = settings(17);
    settings.general.device_uuid = [1; 6];
    let general = &mut settings.general.settings;
    std::mem::swap(&mut general.camera_model_nf, &mut general.camera_model_wf);
    general.stereo_iso = nalgebra::Isometry3::translation(0.1, 0.0, 0.0);
    window.install_tracker(settings);

    window.disconnected();
    assert_eq!(window.general.device_uuid, [0; 6]);
    assert_eq!(
        format!("{:?}", window.general.settings),
        format!("{:?}", default_settings(None))
    );
}

#[test]
fn a_reload_realigns_the_stored_camera_rotation() {
    let (mut window, _runtime) = window();
    window.runner.lock().wfnf_realign = false;
    window.sender.send(Event::Completed {
        attempt: 0,
        result: OperationResult::Reloaded(Box::new(settings(17))),
    });
    window.poll_events();
    assert!(window.runner.lock().wfnf_realign);
}

/// Handles what comes in until `done`.
#[cfg(feature = "sim")]
async fn poll_until(window: &mut ConfigWindow, done: impl Fn(&ConfigWindow) -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done(window) {
            tokio::time::sleep(Duration::from_millis(5)).await;
            window.poll_events();
        }
    })
    .await
    .unwrap();
}

#[cfg(feature = "sim")]
#[test]
fn a_tracker_whose_link_ended_is_let_go() {
    use odyssey_sim::{Command, Simulator};

    let (mut window, runtime) = window();
    runtime.block_on(async {
        let simulator = Arc::new(Simulator::new());
        let plug = |plugged| Command::UnitUsb { plugged };
        simulator.handle().execute(plug(true)).await.unwrap();
        window.connect_simulated(Arc::clone(&simulator));
        poll_until(&mut window, |window| !window.busy()).await;
        assert!(window.device.is_some());
        let revision = window.device_revision();

        simulator.handle().execute(plug(false)).await.unwrap();
        poll_until(&mut window, |window| window.device.is_none()).await;
        assert!(window.device_revision() > revision);
        assert_eq!(window.notice.as_ref().unwrap().title, "Disconnected");

        simulator.handle().execute(plug(true)).await.unwrap();
        window.connect_simulated(Arc::clone(&simulator));
        poll_until(&mut window, |window| !window.busy()).await;
        assert!(window.device.is_some());

        // The end of a link says nothing about the next one, however late it is noticed.
        for plugged in [false, true] {
            simulator.handle().execute(plug(plugged)).await.unwrap();
        }
        let attempt = window.connection_attempt;
        window.connect_simulated(Arc::clone(&simulator));
        poll_until(&mut window, |window| !window.busy()).await;
        window.sender.send(Event::Closed { attempt });
        window.poll_events();
        assert!(window.device.is_some());
    });
}

#[test]
fn save_failure_keeps_successfully_applied_runtime_settings() {
    let (mut window, _runtime) = window();
    window.operation = Some(Operation::Save);
    window.runner.lock().wfnf_realign = false;
    window.sender.send(Event::Completed {
        attempt: 0,
        result: OperationResult::Applied {
            config: Box::new(settings(19).general.settings),
            flash: None,
            error: Some(Notice::error("Not saved", "Flash failed")),
        },
    });
    window.poll_events();
    assert_eq!(window.runner.lock().general_config.impact_threshold, 19);
    assert!(window.runner.lock().wfnf_realign);
    assert_eq!(window.config_revision(), 1);
    assert!(window.flash.is_none());
    assert!(matches!(
        window.notice,
        Some(Notice {
            kind: NoticeKind::Error,
            ..
        })
    ));
    assert!(!window.busy());
}

#[test]
fn an_uploaded_file_only_changes_the_form() {
    let (mut window, _runtime) = window();
    let applied = window.runner.lock().general_config.gyro_config;
    let uploaded = GyroConfig {
        b_x: 0.25,
        ..applied
    };
    window.sender.send(Event::Completed {
        attempt: 0,
        result: OperationResult::Uploaded {
            subject: Subject::Configuration,
            upload: Box::new(Upload::Gyro(uploaded)),
        },
    });
    window.poll_events();
    assert_eq!(window.general.settings.gyro_config, uploaded);
    assert_eq!(window.runner.lock().general_config.gyro_config, applied);
    assert_eq!(window.config_revision(), 0);
}

#[test]
fn worker_panic_releases_busy_state_without_a_completion_event() {
    let (mut window, runtime) = window();
    window.begin_operation(Operation::Reload);
    let (started, received) = tokio::sync::oneshot::channel();
    window.task = Some(runtime.spawn(async move {
        started.send(()).unwrap();
        panic!("simulated configuration worker panic");
    }));
    runtime.block_on(received).unwrap();
    window.poll_events();
    assert!(!window.busy());
    assert!(matches!(
        window.notice,
        Some(Notice {
            kind: NoticeKind::Error,
            ..
        })
    ));
}

#[test]
fn loaded_defaults_are_the_firmwares() {
    let load = |product: ProductId| {
        let mut form = GeneralSettingsForm {
            device_pid: product as u16,
            ..Default::default()
        };
        form.load_defaults();
        form.settings
    };
    let camera = |model: &RosOpenCvIntrinsics<f32>| {
        CameraCalibrationParams::from(RosOpenCvIntrinsicsPod::from(model))
    };

    for product in [ProductId::AtsVm, ProductId::AtsLite] {
        let config = load(product);
        assert_eq!(camera(&config.camera_model_nf), defaults::LEGACY_NF_CAMERA);
        assert_eq!(camera(&config.camera_model_wf), defaults::LEGACY_WF_CAMERA);
        // A tracker at rest measures gravity and must not report impacts.
        assert!(f32::from(config.impact_threshold) > 9.81);
    }
    let config = load(ProductId::AtsPro);
    assert_eq!(camera(&config.camera_model_nf), defaults::PAG7665_CAMERA);
    assert_eq!(config.impact_threshold, defaults::IMPACT_THRESHOLD);
}
