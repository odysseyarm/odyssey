use odyssey_common::{MarkerPower, ScreenCalibration};

use super::*;
use crate::tracking_regression::{AccuracyStatus, evaluate, replay};

#[tokio::test]
async fn independent_synthetic_truth_bounds_production_tracking() {
    for trace in builtin_scenarios() {
        let report = replay(&trace).await.expect("valid synthetic trace");
        assert!(
            report.passed,
            "{}: {:?}; {:?}",
            trace.name, report.violations, report.metrics
        );
        assert_eq!(report.accuracy_status, AccuracyStatus::Checked);
        assert!(report.metrics.truth_matches >= 200, "{}", trace.name);
        assert!(report.metrics.position_matches >= 200, "{}", trace.name);
        if trace.name == "reset-outage-reacquisition" {
            let reset = trace
                .samples
                .iter()
                .position(|sample| matches!(sample.input, Input::Reset))
                .expect("reset event");
            assert!(
                report.capture.outputs[reset..reset + 22]
                    .iter()
                    .all(|output| output.tracking.is_none())
            );
            let recovered = report.capture.outputs[reset + 22]
                .tracking
                .as_ref()
                .expect("optical recovery");
            assert!((recovered.aimpoint[0] - 0.5).abs() < 0.02);
            assert!((recovered.position_m[2] - 2.0).abs() < 0.04);
            assert_eq!(report.metrics.unreacquired_segments, 0);
            assert!(
                report
                    .metrics
                    .max_reacquisition_us
                    .expect("reacquisition metric")
                    <= 10_000
            );
        }
    }
}

#[tokio::test]
async fn imu_gap_preserves_measured_duration_and_bounds_optical_recovery() {
    for trace in builtin_scenarios()
        .into_iter()
        .filter(|trace| trace.name.starts_with("imu-gap-"))
    {
        let mut previous_imu = None;
        let recovered = trace
            .samples
            .iter()
            .position(|sample| {
                matches!(sample.input, Input::Imu { .. })
                    && previous_imu
                        .replace(sample.elapsed_us)
                        .is_some_and(|previous| sample.elapsed_us - previous > 10_000)
            })
            .expect("missing IMU interval");
        let Input::Imu {
            duration_us, gyro, ..
        } = trace.samples[recovered].input
        else {
            panic!("first recovered sample must be IMU");
        };
        assert_eq!(duration_us, 10_000, "{}", trace.name);
        assert!(gyro.iter().any(|rate| rate.abs() > 0.01));
        let report = replay(&trace).await.expect("valid gap trace");
        assert!(report.passed, "{}: {:?}", trace.name, report.violations);
        assert_eq!(
            report.capture.outputs[recovered].tracking.is_some(),
            trace.name != "imu-gap-100ms-confidence-recovery",
            "{}",
            trace.name,
        );
        assert!(
            report.capture.outputs[recovered + 1].tracking.is_some(),
            "{}: first optical report must restore tracking",
            trace.name,
        );
    }
}

#[tokio::test]
async fn finite_wrong_candidate_cannot_pass_absolute_accuracy_limits() {
    let trace = builtin_scenarios().remove(0);
    let baseline = replay(&trace).await.expect("baseline trace");
    assert!(baseline.passed, "{:?}", baseline.violations);
    let mut wrong_aim = baseline.capture.clone();
    for output in &mut wrong_aim.outputs {
        if let Some(tracking) = &mut output.tracking {
            tracking.aimpoint[0] += 0.25;
        }
    }
    let aim_report = evaluate(&trace, &wrong_aim).expect("finite candidate report");
    assert!(!aim_report.passed);
    assert!(aim_report.metrics.aim_rmse.expect("aim accuracy measured") > 0.2);
    let mut wrong_position = baseline.capture;
    for output in &mut wrong_position.outputs {
        if let Some(tracking) = &mut output.tracking {
            tracking.position_m[2] += 0.5;
        }
    }
    let position_report = evaluate(&trace, &wrong_position).expect("finite candidate report");
    assert!(!position_report.passed);
    assert!(
        position_report
            .metrics
            .position_rmse_m
            .expect("position accuracy measured")
            > 0.4
    );
}

#[test]
fn the_scenes_with_a_marker_missing_show_five() {
    let traces = builtin_scenarios();
    let missing: Vec<_> = traces
        .iter()
        .filter(|trace| trace.name.starts_with("marker-"))
        .collect();
    assert_eq!(missing.len(), 4);
    for trace in missing {
        let frames = &trace.scene.as_ref().expect("scene").frames;
        assert!(
            frames
                .iter()
                .all(|frame| frame.visible_marker_ids.len() == 5),
            "{}",
            trace.name
        );
    }
}

#[test]
fn raw_fixture_covers_wrap_loss_and_timing_without_changing_scene_labels() {
    let traces = builtin_scenarios();
    let wrap = traces
        .iter()
        .find(|trace| trace.name == "sensor-timestamp-wrap")
        .expect("wrap scenario");
    let timestamps: Vec<_> = wrap
        .samples
        .iter()
        .filter_map(|sample| match sample.input {
            Input::Imu { timestamp, .. } => Some(timestamp),
            _ => None,
        })
        .collect();
    assert!(timestamps.windows(2).any(|pair| pair[1] < pair[0]));
    let loss = traces
        .iter()
        .find(|trace| trace.name == "optical-loss-reacquisition")
        .expect("loss scenario");
    let scene = loss.scene.as_ref().expect("renderer labels");
    assert_eq!(scene.frames[60].visible_marker_ids.len(), 6);
    assert!(
        matches!(loss.samples[121].input, Input::Markers { points, .. } if points == [[0; 2]; 16])
    );
    assert!(
        matches!(loss.samples[161].input, Input::Markers { points, .. } if points != [[0; 2]; 16])
    );
    let noisy = traces
        .iter()
        .find(|trace| trace.name == "irregular-timing-noise")
        .expect("noise scenario");
    let frames = &noisy.scene.as_ref().expect("scene").frames;
    assert!(
        frames
            .windows(2)
            .any(|pair| pair[0].elapsed_us == pair[1].elapsed_us)
    );
    let distinct_intervals: std::collections::HashSet<_> = frames
        .windows(2)
        .map(|pair| pair[1].elapsed_us - pair[0].elapsed_us)
        .collect();
    assert!(distinct_intervals.len() > 3);
}

#[test]
fn sensor_model_bounds_are_enforced() {
    use odyssey_sim::dataset::{DatasetError, SceneSensor};

    let scene = builtin_scenarios().remove(0).scene.expect("scene");
    let valid = SceneSensor {
        blur_sigma_px: 0.0,
        full_well_electrons: 1.0,
        read_noise_electrons: 0.0,
        bit_depth: 16,
        seed: 0,
    };
    let with = |sensor: SceneSensor| {
        let mut scene = scene.clone();
        scene.cameras[0].sensor = Some(sensor);
        scene.validate()
    };
    assert_eq!(with(valid), Ok(()));
    assert_eq!(
        with(SceneSensor {
            bit_depth: 1,
            ..valid
        }),
        Ok(())
    );
    for invalid in [
        SceneSensor {
            bit_depth: 0,
            ..valid
        },
        SceneSensor {
            bit_depth: 17,
            ..valid
        },
        SceneSensor {
            full_well_electrons: 0.999,
            ..valid
        },
        SceneSensor {
            read_noise_electrons: -0.1,
            ..valid
        },
        SceneSensor {
            blur_sigma_px: f64::NAN,
            ..valid
        },
        SceneSensor {
            blur_sigma_px: f64::INFINITY,
            ..valid
        },
    ] {
        assert_eq!(with(invalid), Err(DatasetError::Camera), "{invalid:?}");
    }
}

#[test]
fn renderer_labels_reject_invalid_pose_references_and_exposure() {
    use odyssey_sim::dataset::DatasetError;

    let scene = builtin_scenarios().remove(0).scene.expect("scene");
    let mut invalid = scene.clone();
    invalid.frames[0].camera_id = "missing-camera".into();
    assert_eq!(invalid.validate(), Err(DatasetError::Frame));
    let mut invalid = scene.clone();
    invalid.frames[0].camera_to_world.orientation_xyzw = [0.0; 4];
    assert_eq!(invalid.validate(), Err(DatasetError::Frame));
    let mut invalid = scene.clone();
    invalid.frames[1].exposure_us = u64::MAX;
    assert_eq!(invalid.validate(), Err(DatasetError::Frame));
    let mut invalid = scene;
    invalid.cameras[0].intrinsics[0][0] = f64::NAN;
    assert_eq!(invalid.validate(), Err(DatasetError::Camera));
}

fn is_grid(display: Display) -> bool {
    matches!(display, Display::WavyGrid | Display::NonlinearProjectorGrid)
}

#[test]
fn authored_grid_cases_expose_planar_fit_error_without_relaxing_production_limits() {
    for (display, (name, scene)) in Display::ALL.into_iter().zip(scene_cases()) {
        scene.validate().expect("valid authored scene");
        let screen = &scene.screens[0];
        let frame = &scene.frames[0];
        let direction = frame
            .camera_to_world
            .rotation()
            .transform_vector(&Vector3::z())
            .into();
        let hit = screen
            .geometry()
            .unwrap()
            .raycast(frame.camera_to_world.position_m, direction)
            .unwrap()
            .unwrap();
        assert_eq!(frame.truth.aimpoint, hit.uv);
        assert_eq!(
            screen.calibration.surface.is_some(),
            is_grid(display),
            "{name}"
        );
        if is_grid(display) {
            let mut planar = screen.clone();
            planar.calibration.surface = None;
            let fit = planar
                .geometry()
                .unwrap()
                .raycast(frame.camera_to_world.position_m, direction)
                .unwrap()
                .unwrap();
            assert!(
                (fit.uv[0] - hit.uv[0]).abs() > 0.005,
                "{name}: planar={:?}, mesh={:?}",
                fit.uv,
                hit.uv
            );
        }
    }
}

#[tokio::test]
async fn tracker_maps_aim_through_measured_display_surface() {
    for (display, trace) in Display::ALL.into_iter().zip(surface_cases()) {
        let report = replay(&trace).await.expect("valid surface trace");
        assert!(report.passed, "{}: {:?}", trace.name, report.violations);
        if !is_grid(display) {
            continue;
        }
        // Same observations and truth, but the tracker only knows the planar fit.
        let mut planar = trace.clone();
        planar.screens[0].calibration.surface = None;
        if let Some(scene) = &mut planar.scene {
            scene.screens[0].calibration.surface = None;
        }
        let planar = replay(&planar).await.expect("valid planar trace");
        let measured = report.metrics.aim_rmse.expect("aim measured");
        let fitted = planar.metrics.aim_rmse.expect("aim measured");
        assert!(
            fitted > 2.0 * measured,
            "{}: surface {measured}, planar {fitted}",
            trace.name
        );
        if display == Display::NonlinearProjectorGrid {
            assert!(!planar.passed, "planar fit must miss the default aim limit");
        }
    }
}

#[test]
fn scene_and_tracker_calibration_disagreement_is_rejected() {
    let changes: [fn(&mut ScreenCalibration<f32>); 3] = [
        |screen| screen.homography[(0, 0)] *= 1.1,
        |screen| screen.object_points[0].x += 0.001,
        |screen| screen.marker_power = MarkerPower::High,
    ];
    let mut trace = surface_cases()
        .into_iter()
        .find(|trace| trace.screens[0].calibration.surface.is_some())
        .expect("a display with a measured surface");
    trace
        .validate()
        .expect("the scene and the tracker share one calibration");
    trace.screens[0].calibration.surface = None;
    trace
        .validate()
        .expect("the tracker may not know the surface");
    for (index, change) in changes.into_iter().enumerate() {
        let mut trace = trace.clone();
        change(&mut trace.scene.as_mut().unwrap().screens[0].calibration);
        let refused = trace.validate().unwrap_err().to_string();
        assert!(
            refused.contains("calibrations must match"),
            "change {index}: {refused}"
        );
    }
}

#[test]
fn relabel_uses_edited_grid_and_preserves_selected_target_transactionally() {
    use odyssey_sim::dataset::DatasetError;

    let mut scene = scene_cases()
        .into_iter()
        .find(|(name, _)| name == "nonlinear-projector-grid")
        .unwrap()
        .1;
    let before = scene.frames[0].truth.aimpoint;
    if let Some(surface) = &mut scene.screens[0].calibration.surface {
        for point in &mut surface.positions_m {
            point[0] *= 1.1;
        }
    }
    scene.frames[0].visible_marker_ids = vec!["stale-authoring-label".into()];
    scene.frames[0].truth.aimpoint = [f64::NAN; 2];
    scene.relabel().unwrap();
    scene.validate().unwrap();
    assert!((scene.frames[0].truth.aimpoint[0] - before[0]).abs() > 0.01);
    let pose = &scene.frames[0].camera_to_world;
    let expected = scene.screens[0]
        .geometry()
        .unwrap()
        .raycast(pose.position_m, [0.0, 0.0, 1.0])
        .unwrap()
        .unwrap();
    assert_eq!(scene.frames[0].truth.aimpoint, expected.uv);
    assert_eq!(
        scene.frames[0].truth.position_m,
        Some([pose.position_m[0], -pose.position_m[1], -pose.position_m[2]])
    );
    let labels = scene
        .frames
        .iter()
        .map(|frame| (frame.truth.aimpoint, frame.visible_marker_ids.clone()))
        .collect::<Vec<_>>();
    scene.frames.last_mut().unwrap().camera_to_world.position_m[0] = 99.0;
    assert_eq!(scene.relabel(), Err(DatasetError::TargetMiss));
    for (frame, (aim, visible)) in scene.frames.iter().zip(labels) {
        assert_eq!(frame.truth.aimpoint, aim);
        assert_eq!(frame.visible_marker_ids, visible);
        assert_eq!(frame.truth.screen_id.get(), 0);
    }
}

#[test]
#[expect(
    clippy::manual_midpoint,
    reason = "Keep synthetic occlusion geometry at its existing coordinates"
)]
fn relabel_hides_marker_behind_another_display_not_coplanar_endpoints() {
    let mut scene = generate(
        "occlusion-label-test",
        Trajectory::Stationary([0.32, 0.37]),
        Obstacle::None,
        Display::CalibrationPlane,
    )
    .scene
    .unwrap();
    scene.relabel().unwrap();
    let marker_id = scene.screens[0].marker_ids[0].clone();
    assert!(scene.frames[0].visible_marker_ids.contains(&marker_id));
    let marker = scene.screens[0]
        .geometry()
        .unwrap()
        .marker_world(0)
        .unwrap();
    let origin = scene.frames[0].camera_to_world.position_m;
    let center: [f64; 3] = std::array::from_fn(|i| (origin[i] + marker[i]) * 0.5);
    let mut occluder = scene.screens[0].clone();
    occluder.id = 1.into();
    occluder.marker_ids = std::array::from_fn(|i| format!("occluder-marker-{i}"));
    for point in &mut occluder.calibration.object_points {
        point.x += 5.0;
    }
    occluder.calibration.surface = Some(odyssey_common::ScreenSurface {
        columns: 2,
        rows: 2,
        positions_m: vec![
            [center[0] - 0.02, center[1] - 0.02, center[2]],
            [center[0] + 0.02, center[1] - 0.02, center[2]],
            [center[0] - 0.02, center[1] + 0.02, center[2]],
            [center[0] + 0.02, center[1] + 0.02, center[2]],
        ],
    });
    scene.screens.push(occluder);
    scene.relabel().unwrap();
    assert!(!scene.frames[0].visible_marker_ids.contains(&marker_id));
    for id in &scene.screens[0].marker_ids[1..] {
        assert!(scene.frames[0].visible_marker_ids.contains(id), "{id}");
    }
}

#[test]
fn geometric_frustum_visibility_honors_radial_distortion() {
    let mut camera = SceneCamera {
        id: "distorted".into(),
        source_id: "source".into(),
        image_size_px: [100, 100],
        intrinsics: [[100.0, 0.0, 50.0], [0.0, 100.0, 50.0], [0.0, 0.0, 1.0]],
        distortion: [0.0; 5],
        sensor: None,
    };
    let pose = ScenePose {
        position_m: [0.0; 3],
        orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
    };
    assert_eq!(
        camera.project_world(&pose, [0.45, 0.0, 1.0]),
        Some([95.0, 50.0])
    );
    camera.distortion[0] = 1.0;
    assert_eq!(camera.project_world(&pose, [0.45, 0.0, 1.0]), None);
}
