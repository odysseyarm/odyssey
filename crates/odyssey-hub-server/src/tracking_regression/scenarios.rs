//! Synthetic engineering regressions, not physical captures or hardware accuracy specifications.

use nalgebra::{UnitQuaternion, Vector3};
use odyssey_sim::dataset::{
    SCENE_SCHEMA_VERSION, SceneCamera, SceneCoordinateBasis, SceneDescription, SceneFrame,
    ScenePose, SceneScreen,
};
use odyssey_usb::device::GeneralSettings;
use opencv_ros_camera::RosOpenCvIntrinsics;

use super::{Input, Provenance, SCHEMA_VERSION, Sample, Screen, Source, Thresholds, Trace, Truth};

const WIDTH_M: f64 = 1.2;
const HEIGHT_M: f64 = 0.675;
const SOURCE_ID: &str = "synthetic-unit-0";
const CAMERA_ID: &str = "synthetic-unit-0-nf";
const FRAME_COUNT: usize = 140;
/// Gravity-mismatch scenes run long enough for the filter to settle before and after the turn.
const GRAVITY_FRAME_COUNT: usize = 800;
/// How far true gravity is from the screen calibration's stored tilt in the gravity-mismatch
/// scenes. A depth camera's accelerometer measures that tilt to a few tenths of a degree; 2°
/// stands for a screen moved since calibration, and is large enough to separate the trackers.
const GRAVITY_TILT_RAD: f64 = 2.0 * core::f64::consts::PI / 180.0;
/// The shooter aims this far left of center for 2 s, then turns across to as far right: about
/// the screen's whole width from 15 ft.
const GRAVITY_TURN_RAD: f64 = 7.0 * core::f64::consts::PI / 180.0;
/// The gravity-mismatch scenes stand 15 ft back and see through the ATS Lite1's PAG7665QN:
/// 320 by 240 pixels with a 197 px focal length, reported in 1/64 px units.
const GRAVITY_DISTANCE_M: f64 = 4.57;
pub(super) const PAG_GRID: [u32; 2] = [320 * 64, 240 * 64];
pub(super) const PAG_FOCAL: f64 = 197.4 * 64.0;
/// Marker centroid noise on each axis, as the half-width of a uniform draw in report units:
/// 0.11 px standard deviation, from a measured calibration's 0.157 px reprojection error.
pub(super) const PAG_CENTROID_NOISE: f64 = 0.11 * 64.0 * 1.732;

#[derive(Clone, Copy)]
enum Trajectory {
    Stationary([f64; 2]),
    StationaryRoll,
    Motion,
    OpticalLoss,
    ResetRecovery,
    TimestampWrap,
    IrregularNoise,
    ImuGap {
        missing_frames: usize,
        live_optics: bool,
    },
    OffAxis,
    /// So close, and rolled a little, that marker 1 is out of the picture.
    Close,
    /// The tracker stands 15 ft back, turns across the screen, holds, and then meets the event.
    /// In the gravity events, true gravity is [`GRAVITY_TILT_RAD`] off the stored screen tilt.
    GravityMismatch(GravityEvent),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GravityEvent {
    None,
    /// The markers are lost for 1.5 s while the IMU keeps reporting.
    Blackout,
    /// One IMU report clips, as from recoil, and the tracker resets its filter.
    Recoil,
    /// Gravity matches the stored tilt, and the accelerometer reads [`ACCEL_BIAS`] off.
    AccelBias,
    /// Gravity matches the stored tilt, and the IMU sits [`IMU_MISALIGN_RAD`] off the camera's
    /// axes. The tracker starts pitched [`START_PITCH_RAD`] up or down, then levels before the
    /// turn, so scenes that differ only in `start_high` end at the same pose.
    Misaligned {
        start_high: bool,
    },
}

/// What the camera sees besides the markers in its view.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Obstacle {
    None,
    /// Something is in front of marker [`COVERED_MARKER`].
    Cover,
    /// `Cover`, and a lamp beside the screen until frame [`LAMP_FRAMES`]. The five markers and the
    /// lamp could be six markers, so tracking must not start.
    CoverAndLamp,
}

const COVERED_MARKER: usize = 4;
const LAMP_FRAMES: usize = 30;
const LAMP_PX: [u16; 2] = [560, 120];

/// Accelerometer offset on the wire axes, in m/s². MEMS accelerometers start a few tens of mg
/// off; 0.1 m/s² is about 10 mg.
const ACCEL_BIAS: [f32; 3] = [0.1, 0.0, 0.1];
/// IMU mounting error against the camera, about an axis between the camera's x and z axes.
const IMU_MISALIGN_RAD: f64 = 1.0 * core::f64::consts::PI / 180.0;
const START_PITCH_RAD: f64 = 4.0 * core::f64::consts::PI / 180.0;

/// Fixed-seed raw observations projected from independent camera poses and scene geometry.
/// Limits guard engineering regressions only and assert no physical performance.
///
/// # Panics
/// Panics if authored synthetic geometry cannot be constructed or projected.
pub fn builtin_scenarios() -> Vec<Trace> {
    let all_markers = [
        ("stationary-center", Trajectory::Stationary([0.5, 0.5])),
        ("stationary-left", Trajectory::Stationary([0.08, 0.5])),
        ("stationary-right", Trajectory::Stationary([0.92, 0.5])),
        ("stationary-top", Trajectory::Stationary([0.5, 0.08])),
        ("stationary-bottom", Trajectory::Stationary([0.5, 0.92])),
        ("stationary-roll", Trajectory::StationaryRoll),
        ("smooth-motion", Trajectory::Motion),
        ("optical-loss-reacquisition", Trajectory::OpticalLoss),
        ("reset-outage-reacquisition", Trajectory::ResetRecovery),
        ("sensor-timestamp-wrap", Trajectory::TimestampWrap),
        ("irregular-timing-noise", Trajectory::IrregularNoise),
        (
            "imu-gap-20ms",
            Trajectory::ImuGap {
                missing_frames: 2,
                live_optics: false,
            },
        ),
        (
            "imu-gap-50ms",
            Trajectory::ImuGap {
                missing_frames: 5,
                live_optics: false,
            },
        ),
        (
            "imu-gap-100ms-confidence-recovery",
            Trajectory::ImuGap {
                missing_frames: 10,
                live_optics: false,
            },
        ),
        (
            "imu-gap-100ms-live-optics",
            Trajectory::ImuGap {
                missing_frames: 10,
                live_optics: true,
            },
        ),
        (
            "gravity-mismatch-turn",
            Trajectory::GravityMismatch(GravityEvent::None),
        ),
        (
            "gravity-mismatch-blackout",
            Trajectory::GravityMismatch(GravityEvent::Blackout),
        ),
        (
            "gravity-mismatch-recoil",
            Trajectory::GravityMismatch(GravityEvent::Recoil),
        ),
        (
            "imu-accel-bias",
            Trajectory::GravityMismatch(GravityEvent::AccelBias),
        ),
        (
            "imu-misaligned-start-high",
            Trajectory::GravityMismatch(GravityEvent::Misaligned { start_high: true }),
        ),
        (
            "imu-misaligned-start-low",
            Trajectory::GravityMismatch(GravityEvent::Misaligned { start_high: false }),
        ),
    ];
    let five_markers = [
        ("marker-out-of-view", Trajectory::Close, Obstacle::None),
        ("marker-covered", Trajectory::Motion, Obstacle::Cover),
        (
            "marker-covered-recoil",
            Trajectory::GravityMismatch(GravityEvent::Recoil),
            Obstacle::Cover,
        ),
        (
            "marker-covered-and-lamp",
            Trajectory::Stationary([0.5, 0.5]),
            Obstacle::CoverAndLamp,
        ),
    ];
    all_markers
        .into_iter()
        .map(|(name, trajectory)| (name, trajectory, Obstacle::None))
        .chain(five_markers)
        .map(|(name, trajectory, obstacle)| {
            generate(name, trajectory, obstacle, Display::CalibrationPlane)
        })
        .collect()
}

/// What shape the display has that the tracker looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Display {
    /// As the calibration has it.
    CalibrationPlane,
    ProjectivePlane,
    WavyGrid,
    NonlinearProjectorGrid,
}

impl Display {
    const ALL: [Self; 4] = [
        Self::CalibrationPlane,
        Self::ProjectivePlane,
        Self::WavyGrid,
        Self::NonlinearProjectorGrid,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::CalibrationPlane => "calibration-plane",
            Self::ProjectivePlane => "projective-plane",
            Self::WavyGrid => "wavy-grid",
            Self::NonlinearProjectorGrid => "nonlinear-projector-grid",
        }
    }
}

/// Authored display-mapping cases.
///
/// Truth is mesh-derived and markers sit on the surface at calibrated UVs. The measured
/// surface travels in the tracker's `ScreenCalibration`, so the tracker maps aim through it.
///
/// # Panics
/// Panics if authored synthetic geometry cannot be constructed or projected.
pub fn surface_cases() -> Vec<Trace> {
    Display::ALL
        .into_iter()
        .map(|display| {
            let name = display.name();
            let trajectory = if display == Display::WavyGrid {
                Trajectory::OffAxis
            } else {
                Trajectory::Stationary([0.32, 0.37])
            };
            let mut trace = generate(name, trajectory, Obstacle::None, display);
            trace.provenance.description = format!(
                "Deterministic {name} display case; mesh-derived truth, markers on the surface, measured surface in the tracker calibration, no physical capture."
            );
            trace
        })
        .collect()
}

/// Builds dataset scenes for the authored display-mapping cases.
///
/// # Panics
/// Panics if authored geometry cannot be constructed, labeled, or relabeled.
pub fn scene_cases() -> Vec<(String, SceneDescription)> {
    surface_cases()
        .into_iter()
        .map(|trace| {
            let mut scene = trace.scene.expect("authored scene");
            scene.provenance = format!(
                "Deterministic {} display geometry; mesh-derived labels, instantaneous exposure, no physical capture.",
                trace.name
            );
            scene.relabel().expect("authored geometry labels");
            (trace.name, scene)
        })
        .collect()
}

fn apply_display(display: Display, screen: &mut SceneScreen) {
    let nonlinear = match display {
        Display::CalibrationPlane => return,
        Display::ProjectivePlane => {
            let unit_to_screen = nalgebra::Matrix3::new(
                WIDTH_M, 0.08, -0.04, 0.03, HEIGHT_M, -0.02, 0.22, -0.08, 1.0,
            );
            screen.calibration.homography =
                unit_to_screen.try_inverse().expect("projective fit").cast();
            return;
        }
        Display::WavyGrid => false,
        Display::NonlinearProjectorGrid => true,
    };
    let columns = 9;
    let rows = 7;
    let mut positions_m = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        for column in 0..columns {
            let u = f64::from(column) / f64::from(columns - 1);
            let v = f64::from(row) / f64::from(rows - 1);
            let tau = std::f64::consts::TAU;
            let pi = std::f64::consts::PI;
            positions_m.push([
                WIDTH_M
                    * (u + if nonlinear {
                        0.12 * (tau * u).sin()
                    } else {
                        0.0
                    }),
                HEIGHT_M
                    * (v + if nonlinear {
                        0.08 * (tau * v).sin()
                    } else {
                        0.0
                    }),
                if nonlinear {
                    0.0
                } else {
                    0.12 * (pi * u).sin() * (pi * v).sin()
                },
            ]);
        }
    }
    // Markers are drawn at their planar-fit UVs, so they land where the surface puts them.
    let homography = screen.calibration.homography.cast::<f64>();
    screen.calibration.surface = Some(odyssey_common::ScreenSurface {
        columns,
        rows,
        positions_m,
    });
    let on_surface = {
        let geometry = screen.geometry().expect("authored grid");
        screen.calibration.object_points.map(|p| {
            let uv = homography * Vector3::new(f64::from(p.x), f64::from(p.y), 1.0);
            let world = geometry
                .point_at_uv([uv.x / uv.z, uv.y / uv.z])
                .expect("marker UV inside display");
            geometry.world_to_screen(world).map(|v| v as f32)
        })
    };
    for (point, measured) in screen.calibration.object_points.iter_mut().zip(on_surface) {
        *point = measured.into();
    }
}

fn generate(name: &str, trajectory: Trajectory, obstacle: Obstacle, display: Display) -> Trace {
    let mut screen = SceneScreen {
        id: 0.into(),
        calibration: odyssey_sim::synthetic_screen_calibration(),
        marker_ids: std::array::from_fn(|index| format!("screen-0-marker-{index}")),
    };
    apply_display(display, &mut screen);
    let calibration = screen.calibration.clone();
    let gravity_event = match trajectory {
        Trajectory::GravityMismatch(event) => Some(event),
        _ => None,
    };
    let gravity = match gravity_event {
        Some(GravityEvent::None | GravityEvent::Blackout | GravityEvent::Recoil) => {
            UnitQuaternion::from_axis_angle(&Vector3::x_axis(), GRAVITY_TILT_RAD)
                * Vector3::new(0.0, 9.81, 0.0)
        }
        _ => Vector3::new(0.0, 9.81, 0.0),
    };
    let camera_from_imu = if matches!(gravity_event, Some(GravityEvent::Misaligned { .. })) {
        UnitQuaternion::from_axis_angle(
            &nalgebra::Unit::new_normalize(Vector3::new(1.0, 0.0, 1.0)),
            IMU_MISALIGN_RAD,
        )
    } else {
        UnitQuaternion::identity()
    };
    let frame_count = if gravity_event.is_some() {
        GRAVITY_FRAME_COUNT
    } else {
        FRAME_COUNT
    };
    let (grid, focal) = if gravity_event.is_some() {
        (PAG_GRID, PAG_FOCAL)
    } else {
        ([640, 480], 500.0)
    };
    let (cx, cy) = (f64::from(grid[0]) / 2.0, f64::from(grid[1]) / 2.0);
    let camera = SceneCamera {
        id: CAMERA_ID.into(),
        source_id: SOURCE_ID.into(),
        image_size_px: grid,
        intrinsics: [[focal, 0.0, cx], [0.0, focal, cy], [0.0, 0.0, 1.0]],
        distortion: [0.0; 5],
        sensor: None,
    };
    let optics =
        RosOpenCvIntrinsics::from_params(focal as f32, 0.0, focal as f32, cx as f32, cy as f32);
    let settings = GeneralSettings {
        camera_model_nf: optics.clone(),
        camera_model_wf: optics,
        ..GeneralSettings::default()
    };
    // Without one of the markers, a second frame has to agree.
    let frames_to_start = if obstacle == Obstacle::None { 1 } else { 2 };
    let mut frames = Vec::with_capacity(frame_count);
    let mut samples = Vec::with_capacity(frame_count * 2);
    let mut elapsed_us = 0_u64;
    let mut previous_elapsed_us = 0;
    let mut noise = Perturbation(0x0d15_ea5e_1234_5678);
    let (missing_frames, live_optics) = match trajectory {
        Trajectory::ImuGap {
            missing_frames,
            live_optics,
        } => (missing_frames, live_optics),
        _ => (0, false),
    };
    for index in 0..frame_count {
        if index != 0 {
            elapsed_us += if matches!(trajectory, Trajectory::IrregularNoise) {
                [7_000, 13_000, 9_000, 11_000, 0, 17_000, 6_000, 10_000][index % 8]
            } else {
                10_000
            };
        }
        let (pose, acceleration) = camera_pose(trajectory, elapsed_us);
        let truth = truth_from_pose(&screen, &pose);
        let mut projected = project(&screen, &camera, &pose);
        if obstacle != Obstacle::None {
            projected[COVERED_MARKER] = None;
        }
        let visible_marker_ids = screen
            .marker_ids
            .iter()
            .zip(&projected)
            .filter(|(_, pixel)| pixel.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        // Wire axes become negated xzy. Rotate proper acceleration into camera coordinates first.
        let proper_acceleration = camera_from_imu.inverse_transform_vector(
            &pose
                .rotation()
                .inverse_transform_vector(&(Vector3::from(acceleration) - gravity)),
        );
        let mut accel = [
            -proper_acceleration.x as f32,
            -proper_acceleration.z as f32,
            -proper_acceleration.y as f32,
        ];
        let gyro = if matches!(
            trajectory,
            Trajectory::ImuGap { .. } | Trajectory::GravityMismatch(_)
        ) && elapsed_us > previous_elapsed_us
        {
            let (previous_pose, _) = camera_pose(trajectory, previous_elapsed_us);
            let rotation = previous_pose.rotation().inverse() * pose.rotation();
            let rate = camera_from_imu.inverse_transform_vector(
                &(rotation.scaled_axis() / ((elapsed_us - previous_elapsed_us) as f64 * 1e-6)),
            );
            [-rate.x as f32, -rate.z as f32, -rate.y as f32]
        } else {
            [0.0; 3]
        };
        frames.push(SceneFrame {
            id: format!("{name}-frame-{index:04}"),
            elapsed_us,
            exposure_us: 0,
            camera_id: CAMERA_ID.into(),
            camera_to_world: pose,
            visible_marker_ids,
            truth: truth.clone(),
        });
        // Missing reports do not extend the measured interval of the first recovered IMU report.
        let missing_imu = (60..60 + missing_frames).contains(&index);
        if missing_imu && !live_optics {
            previous_elapsed_us = elapsed_us;
            continue;
        }
        let is_loss = matches!(trajectory, Trajectory::OpticalLoss);
        let reset_recovery = matches!(trajectory, Trajectory::ResetRecovery);
        let initial_blackout = is_loss && index < 20;
        let reset_blackout = reset_recovery && (40..50).contains(&index);
        let gravity_blackout =
            gravity_event == Some(GravityEvent::Blackout) && (500..650).contains(&index);
        let recoil = gravity_event == Some(GravityEvent::Recoil) && index == 500;
        let restarting = gravity_event == Some(GravityEvent::Recoil)
            && (500..500 + frames_to_start).contains(&index);
        let has_lamp = obstacle == Obstacle::CoverAndLamp;
        let start_after_lamp = LAMP_FRAMES + frames_to_start - 1;
        let blackout = initial_blackout || reset_blackout;
        let unavailable = blackout || (has_lamp && index < start_after_lamp);
        let dropped = blackout || gravity_blackout || (is_loss && (60..80).contains(&index));
        // Coasting through a long blackout and the frames of a recoil reset are not what the
        // gravity scenes measure.
        let unjudged = gravity_blackout || restarting;
        let score = if gravity_event.is_some() {
            index >= 100
        } else {
            is_loss || has_lamp || index >= 20
        };
        if reset_recovery && index == 40 {
            samples.push(Sample {
                elapsed_us,
                source_id: SOURCE_ID.into(),
                input: Input::Reset,
                truth: None,
                expectation: None,
                score,
                image_artifacts: Vec::new(),
            });
        }
        let timestamp_origin = if matches!(trajectory, Trajectory::TimestampWrap) {
            u32::MAX - 65_535
        } else {
            1_000
        };
        if matches!(trajectory, Trajectory::IrregularNoise) {
            for value in &mut accel {
                *value += (noise.next() * 0.002) as f32;
            }
        }
        if recoil {
            accel[1] = 20.0 * 9.81;
        }
        if gravity_event == Some(GravityEvent::AccelBias) {
            for (value, bias) in accel.iter_mut().zip(ACCEL_BIAS) {
                *value += bias;
            }
        }
        // The 100 ms fixture exceeds the tracker's 10-degree attitude uncertainty gate, unless
        // frames keep correcting it.
        let confidence_restart = missing_frames == 10 && index == 70 && !live_optics;
        let imu_valid = !(unavailable
            || (is_loss && index == 20)
            || (reset_recovery && index == 50)
            || (has_lamp && index == start_after_lamp)
            || confidence_restart);
        if !missing_imu {
            samples.push(Sample {
                elapsed_us,
                source_id: SOURCE_ID.into(),
                input: Input::Imu {
                    timestamp: timestamp_origin.wrapping_add(elapsed_us as u32),
                    duration_us: (elapsed_us - previous_elapsed_us) as u32,
                    accel,
                    gyro,
                },
                truth: (imu_valid && !unjudged).then(|| truth.clone()),
                expectation: (!unjudged).then_some(imu_valid),
                score,
                image_artifacts: Vec::new(),
            });
        }
        previous_elapsed_us = elapsed_us;
        let mut points = [[0; 2]; 16];
        if !dropped {
            for (output, pixel) in points.iter_mut().zip(projected) {
                if let Some(mut pixel) = pixel {
                    if matches!(trajectory, Trajectory::IrregularNoise) {
                        pixel[0] += noise.next() * 0.6;
                        pixel[1] += noise.next() * 0.6;
                    }
                    if gravity_event.is_some() {
                        pixel[0] += noise.next() * PAG_CENTROID_NOISE;
                        pixel[1] += noise.next() * PAG_CENTROID_NOISE;
                    }
                    *output = [pixel[0].round() as u16, pixel[1].round() as u16];
                }
            }
        }
        if has_lamp && index < LAMP_FRAMES {
            points[screen.marker_ids.len()] = LAMP_PX;
        }
        samples.push(Sample {
            elapsed_us,
            source_id: SOURCE_ID.into(),
            input: Input::Markers {
                timestamp: Some(timestamp_origin.wrapping_add(elapsed_us as u32)),
                points,
            },
            truth: (!unavailable && !unjudged).then_some(truth),
            expectation: (!unjudged).then_some(!unavailable),
            score,
            image_artifacts: Vec::new(),
        });
    }
    Trace {
        schema_version: SCHEMA_VERSION,
        name: name.into(),
        provenance: Provenance {
            description: "Synthetic pinhole observations with independent trajectory truth; limits are engineering regressions, not hardware specifications.".into(),
            generator: Some("odyssey tracking-regression synthetic scene v1; perturbation seed 0x0d15ea5e12345678".into()),
        },
        scene: Some(SceneDescription {
            schema_version: SCENE_SCHEMA_VERSION,
            provenance: "Synthetic calibrated marker plane; instantaneous exposures; no physical capture or realistic image renderer.".into(),
            coordinate_basis: SceneCoordinateBasis::ScreenXRightYDownZForward,
            screens: vec![screen],
            cameras: vec![camera],
            frames,
        }),
        sources: vec![Source {
            id: SOURCE_ID.into(),
            device_uuid: [0x53, 0x59, 0x4e, 0, 0, 1],
            clock_basis: "Synthetic arrival microseconds from trace start; sensor IMU microseconds use separate stated offset (1000, or 4294901760 in wrap scenario), modulo 2^32; equal-time array order is IMU then optics. Optical reports use the IMU's clock.".into(),
            settings,
        }],
        screens: vec![Screen { id: 0.into(), calibration }],
        samples,
        // From 15 ft, marker noise alone gives 43 to 46 mm position RMSE and a 0.015 jump. A
        // tracker whose gravity stays at the stored tilt coasts off through the blackout and
        // jumps 0.027 when the markers return.
        thresholds: if gravity_event.is_some() {
            Thresholds {
                min_availability: 0.99,
                min_truth_matches: 200,
                max_aim_rmse: Some(0.003),
                max_position_rmse_m: Some(0.055),
                max_jump: Some(0.02),
                max_reacquisition_us: Some(10_000),
            }
        } else {
            Thresholds {
                min_availability: 0.99,
                min_truth_matches: 200,
                max_aim_rmse: Some(0.02),
                max_position_rmse_m: Some(0.04),
                max_jump: Some(0.03),
                max_reacquisition_us: Some(10_000),
            }
        },
    }
}

fn camera_pose(trajectory: Trajectory, elapsed_us: u64) -> (ScenePose, [f64; 3]) {
    let mut aim = match trajectory {
        Trajectory::Stationary(aim) => aim,
        _ => [0.5, 0.5],
    };
    let mut z = if matches!(trajectory, Trajectory::GravityMismatch(_)) {
        -GRAVITY_DISTANCE_M
    } else {
        -2.0
    };
    let mut acceleration = [0.0; 3];
    let time = elapsed_us.saturating_sub(200_000) as f64 / 1_000_000.0;
    if matches!(trajectory, Trajectory::Motion | Trajectory::ImuGap { .. }) {
        aim[0] += 0.06 * (1.0 - (2.0 * time).cos());
        aim[1] += 0.06 * (1.0 - (1.3 * time).cos());
        z += 0.03 * (1.0 - (1.1 * time).cos());
        if elapsed_us > 200_000 {
            acceleration = [
                WIDTH_M * 0.06 * 4.0 * (2.0 * time).cos(),
                HEIGHT_M * 0.06 * 1.69 * (1.3 * time).cos(),
                0.03 * 1.21 * (1.1 * time).cos(),
            ];
        }
    }
    let mut pose = ScenePose {
        position_m: [aim[0] * WIDTH_M, aim[1] * HEIGHT_M, z],
        orientation_xyzw: if matches!(trajectory, Trajectory::StationaryRoll) {
            [0.0, 0.0, 0.02_f64.sin(), 0.02_f64.cos()]
        } else if matches!(trajectory, Trajectory::ImuGap { .. }) {
            let half_roll = 0.05 * (1.0 - (2.0 * time).cos());
            [0.0, 0.0, half_roll.sin(), half_roll.cos()]
        } else {
            [0.0, 0.0, 0.0, 1.0]
        },
    };
    if matches!(trajectory, Trajectory::OffAxis) {
        pose.position_m = [0.18, HEIGHT_M * 0.37, -2.0];
        pose.orientation_xyzw = [0.0, 0.09_f64.sin(), 0.0, 0.09_f64.cos()];
    }
    if matches!(trajectory, Trajectory::Close) {
        pose.position_m = [0.82, HEIGHT_M * 0.5, -0.9];
        pose.orientation_xyzw = [0.0, 0.0, 0.05_f64.sin(), 0.05_f64.cos()];
    }
    if matches!(trajectory, Trajectory::GravityMismatch(_)) {
        // Turns in place over one second, from 2 s to 3 s, with a smooth start and stop.
        let progress = ((elapsed_us as f64 / 1e6 - 2.0).clamp(0.0, 1.0) * core::f64::consts::PI)
            .cos()
            .mul_add(-0.5, 0.5);
        let half_turn = 0.5 * GRAVITY_TURN_RAD * 2.0f64.mul_add(progress, -1.0);
        let yaw = UnitQuaternion::from_axis_angle(&Vector3::y_axis(), half_turn * 2.0);
        let pitch = match trajectory {
            Trajectory::GravityMismatch(GravityEvent::Misaligned { start_high }) => {
                // Levels from the start pitch between 0.5 s and 1.5 s.
                let level = ((elapsed_us as f64 / 1e6 - 0.5).clamp(0.0, 1.0)
                    * core::f64::consts::PI)
                    .cos()
                    .mul_add(0.5, 0.5);
                let sign = if start_high { -1.0 } else { 1.0 };
                sign * START_PITCH_RAD * level
            }
            _ => 0.0,
        };
        let [x, y, z, w] = {
            let q = yaw * UnitQuaternion::from_axis_angle(&Vector3::x_axis(), pitch);
            [q.i, q.j, q.k, q.w]
        };
        pose.orientation_xyzw = [x, y, z, w];
    }
    (pose, acceleration)
}

fn truth_from_pose(screen: &SceneScreen, pose: &ScenePose) -> Truth {
    let [x, y, z] = pose.position_m;
    let forward: [f64; 3] = pose.rotation().transform_vector(&Vector3::z()).into();
    let hit = screen
        .geometry()
        .expect("authored screen")
        .raycast(pose.position_m, forward)
        .expect("finite camera ray")
        .expect("authored camera aims at display");
    Truth {
        aimpoint: hit.uv,
        position_m: Some([x, -y, -z]),
        screen_id: screen.id,
    }
}

fn project(screen: &SceneScreen, camera: &SceneCamera, pose: &ScenePose) -> [Option<[f64; 2]>; 6] {
    let geometry = screen.geometry().expect("authored screen");
    std::array::from_fn(|index| {
        let marker = geometry
            .marker_world(index)
            .expect("canonical marker index");
        let [u, v] = camera.project_world(pose, marker)?;
        ((1.0..=f64::from(camera.image_size_px[0] - 1)).contains(&u)
            && (1.0..=f64::from(camera.image_size_px[1] - 1)).contains(&v))
        .then_some([u, v])
    })
}

/// Fixed-seed LCG. Output is uniform in [-1, 1].
pub(super) struct Perturbation(pub(super) u64);

impl Perturbation {
    pub(super) fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        f64::from((self.0 >> 32) as u32) / f64::from(u32::MAX) * 2.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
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
}
