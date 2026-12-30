use std::time::Duration;

use odyssey_autocalib::session::save_calibration;
use odyssey_hub_common::device::{
    DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::events::{DeviceEvent, Event};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::{ImpactReport, ImuReport};
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::device_tasks::context::SavedSettings;

/// The only screen in most of these tests.
const SCREEN: ScreenId = ScreenId::new(0);

fn only_screen(calibrations: &Calibrations) -> &odyssey_common::ScreenCalibration<f32> {
    calibrations.get(SCREEN).expect("it is calibrated")
}

#[test]
fn only_the_screens_in_scope_are_matched() {
    let screen = |marker_power| odyssey_common::ScreenCalibration {
        marker_power,
        surface: None,
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::identity(),
        object_points: [Point3::origin(); MARKERS],
    };
    let screens = Arc::new(
        [
            (1, screen(MarkerPower::High)),
            (2, screen(MarkerPower::Low)),
            (3, screen(MarkerPower::Low)),
        ]
        .map(|(id, screen)| (ScreenId::new(id), screen))
        .into_iter()
        .collect::<Calibrations>(),
    );
    let only = |ids: &[u8]| ScreenScope::Screens(ids.iter().copied().map(ScreenId::new).collect());
    let mut tracker = DeviceTracker::new(None);
    for (scope, expected) in [
        (ScreenScope::Automatic, &[2, 3][..]),
        (only(&[1]), &[1][..]),
        (ScreenScope::Inactive, &[][..]),
        (only(&[3, 5]), &[3][..]),
    ] {
        tracker.select_screen_scope(scope);
        let active = tracker.calibrations_for_frame(Arc::clone(&screens));
        assert!(
            active
                .iter()
                .map(|(id, _)| id.get())
                .eq(expected.iter().copied())
        );
    }
}

#[test]
fn zeroing_aims_at_measured_surface_instead_of_fitted_plane() {
    let calibrations = Calibrations::from_iter([(
        SCREEN,
        odyssey_common::ScreenCalibration {
            marker_power: MarkerPower::default(),
            surface: Some(odyssey_common::ScreenSurface {
                columns: 2,
                rows: 2,
                positions_m: vec![
                    [0.0, 0.0, 0.5],
                    [1.0, 0.0, 0.5],
                    [0.0, 1.0, 0.5],
                    [1.0, 1.0, 0.5],
                ],
            }),
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::identity(),
            object_points: [Point3::origin(); odyssey_common::MARKER_PATTERN_LEN],
        },
    )]);
    let pose = Pose {
        rotation: Matrix3::identity(),
        translation: Vector3::new(0.0, 0.0, -1.0),
    };
    let event = TrackingEvent {
        timestamp: 0,
        aimpoint: Vector2::zeros(),
        pose,
        aim_pose: pose,
        distance: 1.0,
        screen_id: SCREEN,
    };
    let offset = calculate_zero_offset_from_tracking_event(
        Translation3::identity(),
        Point2::new(0.75, 0.25),
        &calibrations,
        &event,
    )
    .expect("surface target is reachable");
    let expected = Vector3::new(0.75, 0.25, -0.5).normalize();
    assert!((offset * Vector3::z() - expected).norm() < 1e-5);
}

#[test]
fn zeroing_needs_the_calibration_of_the_screen_in_the_event() {
    let calibrations = Calibrations::from_iter([(
        SCREEN,
        odyssey_common::ScreenCalibration {
            marker_power: MarkerPower::default(),
            surface: None,
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::identity(),
            object_points: [Point3::origin(); odyssey_common::MARKER_PATTERN_LEN],
        },
    )]);
    let pose = Pose {
        rotation: Matrix3::identity(),
        translation: Vector3::new(0.0, 0.0, -1.0),
    };
    let mut event = TrackingEvent {
        timestamp: 0,
        aimpoint: Vector2::zeros(),
        pose,
        aim_pose: pose,
        distance: 1.0,
        screen_id: SCREEN,
    };
    let calculate = |event: &TrackingEvent| {
        calculate_zero_offset_from_tracking_event(
            Translation3::identity(),
            Point2::new(0.5, 0.5),
            &calibrations,
            event,
        )
    };
    assert!(calculate(&event).is_some());
    event.screen_id = ScreenId::new(1);
    assert!(calculate(&event).is_none());
}

#[test]
fn level_sensor_sees_gravity_along_y() {
    let gravity = gravity_in_sensor_frame(&Rotation3::identity());
    assert_eq!(gravity.into_inner(), Vector3::new(0.0, 1.0, 0.0));
}

#[test]
fn empty_marker_slots_are_dropped() {
    let points = [Point2::new(0, 0), Point2::new(5, 0), Point2::new(0, 7)];
    assert_eq!(
        detected_points(&points),
        vec![Point2::new(5.0, 0.0), Point2::new(0.0, 7.0)]
    );
}

#[test]
fn a_zero_from_the_client_pose_rotates_the_sight_origin_with_the_tracker() {
    let screens = edge_calibrations();
    let mut filter = FoveatedAimpointState::new();
    let target = Point2::new(0.7, 0.4);
    let zero = Isometry3::from_parts(
        Translation3::new(0.019, -0.081, 0.0),
        UnitQuaternion::from_scaled_axis(Vector3::new(0.018, 0.012, 0.0)),
    );
    for roll in [-0.55, 0.0, 0.55] {
        let orientation = UnitQuaternion::from_euler_angles(0.15, -0.1, roll);
        let on_screen = only_screen(&screens).point_at_uv(target).unwrap().coords;
        filter.filter.orientation = orientation;
        filter.filter.position =
            (on_screen - orientation * (zero * Point3::new(0., 0., 2.5)).coords).into();
        let (rotation, translation, aim) =
            ats_helpers::get_raycast_aimpoint(&filter, only_screen(&screens), Some(zero));
        assert!((aim.unwrap().0 - target).norm() < 1e-5);
        let pose = transform_pose_for_client(*rotation.matrix(), translation.vector);
        let aim_pose = sight_pose(*rotation.matrix(), translation.vector, Some(zero));
        let line = (client_axis_flip() * on_screen - aim_pose.translation).normalize();
        assert!(
            (line + aim_pose.rotation.column(2)).norm() < 1e-5,
            "the sight line misses the aimpoint at roll {roll}"
        );
        let start = client_axis_flip() * zero.translation.vector;
        assert!((aim_pose.translation - pose.translation - pose.rotation * start).norm() < 1e-5);
        let bare = sight_pose(*rotation.matrix(), translation.vector, None);
        assert_eq!(
            (bare.rotation, bare.translation),
            (pose.rotation, pose.translation)
        );
        let event = TrackingEvent {
            timestamp: 0,
            screen_id: SCREEN,
            pose,
            aim_pose,
            distance: 2.5,
            aimpoint: target.coords,
        };
        let fitted =
            calculate_zero_offset_from_tracking_event(zero.translation, target, &screens, &event)
                .unwrap();
        assert!(fitted.angle_to(&zero.rotation) < 1e-5);
    }
}

/// The calibration wizard's edge pattern on a 55 inch screen (see `tests/marker_order.rs`).
fn edge_calibrations() -> Arc<Calibrations> {
    let calibrations = Calibrations::from_iter([(
        SCREEN,
        odyssey_common::ScreenCalibration {
            marker_power: MarkerPower::default(),
            surface: None,
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::identity(),
            object_points: [
                [0.24, 0.68],
                [0.24, 0.0],
                [0.96, 0.0],
                [0.6, 0.0],
                [0.6, 0.68],
                [0.96, 0.68],
            ]
            .map(|[x, y]| Point3::new(x, y, 0.0)),
        },
    )]);
    Arc::new(calibrations)
}

fn lite1_tracker() -> DeviceTracker {
    let mut tracker = DeviceTracker::new(None);
    tracker.set_cameras(CameraModels {
        near_field: RosOpenCvIntrinsics::from_params(12645.0, 0.0, 12645.0, 10240.0, 7680.0),
        ..CameraModels::placeholder()
    });
    tracker
}

/// Report coordinates of the pattern as a level camera 2.5 m in front of the screen sees it,
/// listed out of pattern order.
fn seen_from_front(calibrations: &Calibrations) -> Vec<Point2<f32>> {
    let camera_at = Vector3::new(0.6, 0.612, -2.5);
    [3, 0, 5, 1, 4, 2]
        .map(|i| {
            let at = only_screen(calibrations).object_points[i].coords - camera_at;
            Point2::new(
                12645.0 * at.x / at.z + 10240.0,
                12645.0 * at.y / at.z + 7680.0,
            )
        })
        .to_vec()
}

#[test]
fn a_tracking_filter_reports_the_pattern_points_it_matched() {
    let calibrations = edge_calibrations();
    let seen = seen_from_front(&calibrations);
    let mut tracker = lite1_tracker();
    let matched = tracker.observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &calibrations);
    assert!(tracker.timeline.now().init());
    let mut expected: Vec<[u16; 2]> = seen
        .iter()
        .map(|p| [p.x.round() as u16, p.y.round() as u16])
        .collect();
    let mut got = matched.to_vec();
    expected.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, expected);
}

#[test]
fn an_unmatched_pattern_is_blamed_on_the_tilt_only_when_the_accelerometer_fits() {
    let calibrations = edge_calibrations();
    let tracker = lite1_tracker();
    let seen = seen_from_front(&calibrations);
    let markers = build_markers_from_points(&seen, tracker.near_field(), None);
    let level = gravity_in_sensor_frame(&Rotation3::identity());
    let tilted = gravity_in_sensor_frame(&Rotation3::from_axis_angle(&Vector3::y_axis(), 0.5));
    let (still, falling) = (Vector3::new(0.0, 0.0, 9.8), Vector3::zeros());
    for missing in [0, 1] {
        let markers = &markers[missing..];
        let reason =
            |gravity, accel| unmatched::reason(markers, gravity, accel, &calibrations, false);
        assert!(reason(level, still).contains("tracking did not start"));
        assert!(reason(tilted, still).contains("filtered tilt is wrong"));
        assert!(reason(tilted, falling).contains("fit no screen"));
    }
    let screen = only_screen(&calibrations);
    let two = [0, 1].map(|id| (ScreenId::new(id), screen.clone()));
    for (calibrations, other_screens) in
        [(&two.into_iter().collect(), false), (&*calibrations, true)]
    {
        let reason = unmatched::reason(&markers[1..], level, still, calibrations, other_screens);
        assert!(reason.contains("one marker is missing"), "{reason}");
    }
}

/// Whether tracking starts on `own` when the camera sees `seen`.
fn starts(own: ScreenId, calibrated: Calibrations, seen: &[Point2<f32>]) -> bool {
    let mut tracker = lite1_tracker();
    tracker.select_screen_scope(ScreenScope::Screens([own].into_iter().collect()));
    let followed = tracker.calibrations_for_frame(Arc::new(calibrated));
    for timestamp in [0, 5_555, 11_110] {
        let units = MarkersReport::UNITS_PER_PX;
        tracker.observe_with(timestamp, seen, &[], units, &followed);
    }
    tracker.timeline.now().init()
}

/// A tracker only looks for the screens of its group, but its camera also sees the others.
#[test]
fn five_markers_of_a_screen_in_another_group_do_not_start_tracking() {
    let shown = edge_calibrations();
    let own_id = ScreenId::new(SCREEN.get() + 1);
    let mut own = only_screen(&shown).clone();
    own.object_points[0].x += 0.3;
    // Without the marker that differs. It is the second one that `seen_from_front` lists.
    let mut seen = seen_from_front(&shown);
    seen.remove(1);
    let alone = Calibrations::from_iter([(own_id, own.clone())]);
    assert!(starts(own_id, alone, &seen));
    let both = [(SCREEN, only_screen(&shown).clone()), (own_id, own)];
    assert!(!starts(own_id, both.into_iter().collect(), &seen));
}

/// The hub doesn't know the screens of another computer, so `MARKERS.md` asks for this.
#[test]
fn two_different_markers_tell_a_screen_from_an_unknown_one() {
    let shown = edge_calibrations();
    let mut own = only_screen(&shown).clone();
    own.object_points[0].x += 0.2;
    own.object_points[3].x -= 0.2;
    for missing in 0..MARKERS {
        let mut seen = seen_from_front(&shown);
        seen.remove(missing);
        let alone = Calibrations::from_iter([(SCREEN, own.clone())]);
        assert!(!starts(SCREEN, alone, &seen), "without {missing}");
    }
}

#[tokio::test]
async fn five_markers_that_do_not_start_tracking_are_logged() {
    let calibrations = edge_calibrations();
    let mut points = seen_points(&calibrations);
    let (device, context, _events) = connected(calibrations);
    points[0] = Point2::origin();
    for (points, is_logged) in [(points, true), ([Point2::origin(); 16], false)] {
        let mut tracker = lite1_tracker();
        // On its side, so the markers don't fit.
        let motion = DeviceStreamEvent::Imu(
            ImuReport {
                timestamp: 10_000,
                duration_us: 10_000,
                accel: Vector3::new(9.81, 0.0, 0.0),
                gyro: Vector3::zeros(),
            }
            .into(),
        );
        let timestamp = 6_000;
        let frame = DeviceStreamEvent::Markers(MarkersReport { timestamp, points });
        tracker
            .handle_reports(&device, vec![motion, frame], &context)
            .await;
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(tracker.unmatched.record(true, later).is_some(), is_logged);
    }
}

/// An sd that passes the limit with room to spare.
const GOOD_SD: f64 = 0.0005;

/// A direction at the center of a 2° azimuth and elevation bin.
fn view_in_bin(azimuth: i32, elevation: i32) -> Vector3<f64> {
    let az = (f64::from(azimuth) + 0.5) * VIEW_BIN_RAD;
    let el = (f64::from(elevation) + 0.5) * VIEW_BIN_RAD;
    Vector3::new(az.sin() * el.cos(), el.sin(), az.cos() * el.cos())
}

/// One solve that moves marker 4 by `shift_x` and pins it to `sd_m`, from frames in the
/// given azimuth bins.
struct Solve {
    shift_x: f32,
    sd_m: f64,
    azimuths: std::ops::Range<i32>,
}

fn refinement_moving_marker_4(stored: &Calibrations, solve: &Solve) -> Refinement {
    let mut markers = only_screen(stored).object_points;
    markers[4].x += solve.shift_x;
    Refinement {
        intrinsics: Intrinsics {
            fx: 12645.0,
            fy: 12645.0,
            cx: 10240.0,
            cy: 7680.0,
        },
        markers: markers.map(nalgebra::OPoint::cast),
        focal_sd: 0.0,
        rms_before: 1.0,
        rms_after: 0.1,
        moved_markers: vec![4],
        marker_covariance: [Matrix2::identity() * solve.sd_m.powi(2); MARKERS],
        view_directions: solve
            .azimuths
            .clone()
            .map(|azimuth| view_in_bin(azimuth, 0))
            .collect(),
    }
}

#[test]
fn a_marker_shift_is_saved_only_when_two_independent_solves_fit_within_the_cap() {
    let stored = edge_calibrations();
    let saved_after = |solves: &[Solve]| {
        let mut tracker = lite1_tracker();
        tracker.refinement.source = Some(Arc::clone(&stored));
        for solve in solves {
            tracker.apply_refinement(SCREEN, &refinement_moving_marker_4(&stored, solve), &stored);
            assert!(tracker.refinement.estimator.is_none());
        }
        tracker.refinement.pending_save.take()
    };
    let solve = |shift_x, sd_m, azimuths| Solve {
        shift_x,
        sd_m,
        azimuths,
    };

    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10)]).is_none(),
        "one solve is not enough"
    );
    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.02, GOOD_SD, 0..10)]).is_none(),
        "the second solve saw nothing the first did not"
    );
    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.0205, GOOD_SD, 1..11)]).is_none(),
        "one new bin in ten is under the share"
    );
    assert!(
        saved_after(&[solve(0.02, 0.0015, 0..10), solve(0.0205, GOOD_SD, 10..20)]).is_none(),
        "the first solve leaves the marker 1.5 mm uncertain"
    );
    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.0205, 0.0015, 10..20)]).is_none(),
        "the second solve leaves the marker 1.5 mm uncertain"
    );
    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.0225, GOOD_SD, 10..20)]).is_none(),
        "2.5 mm apart is 12.5 against the 9.21 limit"
    );
    assert!(
        saved_after(&[solve(0.04, GOOD_SD, 0..10), solve(0.04, GOOD_SD, 10..20)]).is_none(),
        "4 cm is past the cap"
    );
    assert!(
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.0205, GOOD_SD, 2..12)]).is_some(),
        "two new bins in ten meet the share"
    );

    let (corrected, correction) =
        saved_after(&[solve(0.02, GOOD_SD, 0..10), solve(0.0205, GOOD_SD, 10..20)])
            .expect("two independent consistent solves save");
    assert_eq!(correction.screen_id, SCREEN);
    assert_eq!(correction.previous, *only_screen(&stored));
    assert_eq!(correction.moved.len(), 1);
    assert_eq!(correction.moved[0].marker, 4);
    assert!((correction.moved[0].shift_m[0] - 0.0205).abs() < 1e-6);
    for (k, (new, old)) in corrected
        .object_points
        .iter()
        .zip(&only_screen(&stored).object_points)
        .enumerate()
    {
        let expected = if k == 4 { 0.0205 } else { 0.0 };
        assert!((new.x - old.x - expected).abs() < 1e-6, "marker {k}");
    }
}

/// Marker 4 sits 3 cm from where the stored pattern says, and `seen` is what a camera in front
/// of it reports.
struct MovedMarker4 {
    stored: Arc<Calibrations>,
    truth: Arc<Calibrations>,
    seen: Vec<Point2<f32>>,
    target: Point2<f32>,
}

impl MovedMarker4 {
    fn new() -> Self {
        let stored = edge_calibrations();
        let mut truth = (*stored).clone();
        truth.get_mut(SCREEN).unwrap().object_points[4].x += 0.03;
        Self {
            seen: seen_from_front(&truth),
            stored,
            truth: Arc::new(truth),
            target: Point2::new(0.3, 0.2),
        }
    }

    /// A tracker zeroed with the stored pattern, which absorbs part of its error.
    fn zeroed(&self) -> (DeviceTracker, UnitQuaternion<f32>) {
        let mut tracker = lite1_tracker();
        self.settle(&mut tracker, &self.stored);
        let zero = ats_helpers::calculate_zero_offset_quat(
            Translation3::identity(),
            self.target,
            self.stored.for_cv(),
            tracker.timeline.now(),
        )
        .expect("zero");
        tracker.record_zero(Translation3::identity(), self.target, None);
        (tracker, zero)
    }

    /// Shows the tracker its frame with the server's list. A fresh solve stands in for the
    /// filter catching up with changed optics.
    fn settle(&self, tracker: &mut DeviceTracker, server: &Arc<Calibrations>) {
        let list = tracker.calibrations_for_frame(Arc::clone(server));
        tracker.timeline.reset();
        tracker.observe_with(0, &self.seen, &[], MarkersReport::UNITS_PER_PX, &list);
    }

    /// Shows the tracker one frame of a walk from one side of the screen to the other and back,
    /// to and from it. Returns how many markers it matched.
    fn walk(&self, tracker: &mut DeviceTracker, step: u16) -> usize {
        let phase = f32::from(step) * 0.1;
        let side = Rotation3::from_axis_angle(&Vector3::y_axis(), 0.5 * phase.sin());
        let away = 2.2 + 0.5 * (0.37 * phase).cos();
        let camera_at = Vector3::new(0.6, 0.5, 0.0) - side * Vector3::new(0.0, 0.0, away);
        let seen = only_screen(&self.truth).object_points.map(|marker| {
            let at = side.inverse() * (marker.coords - camera_at);
            Point2::new(
                12645.0 * at.x / at.z + 10240.0,
                12645.0 * at.y / at.z + 7680.0,
            )
        });
        let list = tracker.calibrations_for_frame(Arc::clone(&self.stored));
        tracker.timeline.reset();
        tracker
            .observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &list)
            .len()
    }

    /// A solve that finds marker 4 this far from where it is.
    fn refinement(&self, error_m: f64) -> Refinement {
        let mut refinement = Refinement {
            intrinsics: Intrinsics {
                fx: 12645.0,
                fy: 12645.0,
                cx: 10240.0,
                cy: 7680.0,
            },
            markers: only_screen(&self.truth)
                .object_points
                .map(nalgebra::OPoint::cast),
            focal_sd: 0.0,
            rms_before: 1.0,
            rms_after: 0.1,
            moved_markers: vec![4],
            marker_covariance: [Matrix2::zeros(); MARKERS],
            view_directions: Vec::new(),
        };
        refinement.markers[4].x += error_m;
        refinement
    }

    fn refine(&self, tracker: &mut DeviceTracker, error_m: f64) {
        let list = tracker.calibrations_for_frame(Arc::clone(&self.stored));
        tracker.apply_refinement(SCREEN, &self.refinement(error_m), &list);
    }

    /// How far from the target the tracker aims with this zero.
    fn miss(&self, tracker: &DeviceTracker, zero: UnitQuaternion<f32>) -> f32 {
        let offset = Isometry3::from_parts(Translation3::identity(), zero);
        let aim = ats_helpers::get_raycast_aimpoint(
            tracker.timeline.now(),
            only_screen(&self.truth),
            Some(offset),
        );
        (aim.2.expect("aims at the screen").0 - self.target).norm()
    }
}

/// Shows the tracker what it sees while someone walks around the screen, until a solve is due.
fn walk_until_a_solve_is_due(
    screen: &MovedMarker4,
    tracker: &mut DeviceTracker,
) -> CalibrationSolve {
    (0..1_000)
        .find_map(|step| {
            screen.walk(tracker, step);
            tracker.take_solve()
        })
        .expect("a walk shows enough")
}

#[test]
fn frames_are_matched_while_a_solve_runs() {
    let screen = MovedMarker4::new();
    let mut tracker = lite1_tracker();
    let solve = walk_until_a_solve_is_due(&screen, &mut tracker);
    for step in 0..200 {
        assert_eq!(screen.walk(&mut tracker, step), MARKERS);
        assert!(tracker.take_solve().is_none(), "one at a time");
    }
    assert!(tracker.refinement.accepted.is_none());

    tracker.solved(solve.run());
    let refined = tracker.screen_in_use(SCREEN).expect("it is calibrated");
    let truth = only_screen(&screen.truth);
    let miss = refined.object_points[4] - truth.object_points[4];
    assert!(miss.norm() < 0.002, "marker 4 is off by {miss}");
    // The next one starts from nothing.
    walk_until_a_solve_is_due(&screen, &mut tracker);
}

#[test]
fn a_solve_of_a_calibration_that_was_replaced_is_not_used() {
    let screen = MovedMarker4::new();
    let mut tracker = lite1_tracker();
    let solve = walk_until_a_solve_is_due(&screen, &mut tracker);
    screen.settle(&mut tracker, &screen.truth);
    tracker.solved(solve.run());
    assert!(tracker.refinement.accepted.is_none());
}

#[test]
fn a_solve_from_before_a_reset_is_not_used() {
    let screen = MovedMarker4::new();
    let mut tracker = lite1_tracker();
    let solve = walk_until_a_solve_is_due(&screen, &mut tracker);
    tracker.refinement = NearFieldRefinement::default();
    tracker.solved(solve.run());
    assert!(tracker.refinement.accepted.is_none());
}

#[test]
fn a_correction_is_dropped_once_another_calibration_is_saved() {
    let stored = edge_calibrations();
    let previous = only_screen(&stored).clone();
    let correction = Correction {
        screen_id: SCREEN,
        at_unix_ms: 1,
        moved: Vec::new(),
        previous: previous.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = save_calibration(dir.path(), SCREEN, &previous).unwrap();
    assert!(corrects_current(dir.path(), &stored, &correction));

    // Hand edits are allowed, with comments as in the other settings files.
    let json = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("// Checked in May\n{json}")).unwrap();
    assert!(corrects_current(dir.path(), &stored, &correction));

    let mut newer = previous;
    newer.marker_power = MarkerPower::High;
    save_calibration(dir.path(), SCREEN, &newer).unwrap();
    assert!(!corrects_current(dir.path(), &stored, &correction));
}

/// A zero taken with the stored pattern absorbs part of its error. Once a refinement corrects
/// the marker, the zero must follow, or the zero point drifts off target.
#[test]
fn a_refinement_keeps_the_zero_point_on_target() {
    let screen = MovedMarker4::new();
    let (mut tracker, stored_zero) = screen.zeroed();
    screen.refine(&mut tracker, 0.0);
    let followed = tracker.pending_zero.take().expect("zero recomputed");
    screen.settle(&mut tracker, &screen.stored);
    let stale = screen.miss(&tracker, stored_zero);
    let kept = screen.miss(&tracker, followed);
    assert!(kept < 1e-3, "followed zero misses by {kept}");
    assert!(stale > 5.0 * kept, "stale zero misses by only {stale}");

    // The next solve finds the same marker, because it starts from the stored pattern.
    screen.refine(&mut tracker, 1e-4);
    let again = tracker.pending_zero.take().expect("zero recomputed");
    let kept = screen.miss(&tracker, again);
    assert!(
        kept < 1e-3,
        "zero misses by {kept} after the second refinement"
    );

    // Two solves that agree get the marker saved, which makes a new list.
    screen.settle(&mut tracker, &screen.truth);
    let saved = tracker.pending_zero.take().expect("zero recomputed");
    let kept = screen.miss(&tracker, saved);
    assert!(
        kept < 1e-3,
        "zero misses by {kept} once the marker is saved"
    );
}

/// The tracker has moved by the time a zero from a shot arrives, for one from the recoil.
#[test]
fn a_zero_from_a_shot_follows_a_refinement_from_the_pose_of_the_shot() {
    let screen = MovedMarker4::new();
    let (mut tracker, _) = screen.zeroed();
    screen.refine(&mut tracker, 0.0);
    let expected = tracker.pending_zero.take().expect("zero recomputed");

    let follow = |age_us: u32| {
        let mut tracker = lite1_tracker();
        screen.settle(&mut tracker, &screen.stored);
        let filter = tracker.timeline.now();
        let pose = transform_pose_for_client(
            *filter.filter.orientation.to_rotation_matrix().matrix(),
            filter.filter.position.coords,
        );
        let event = TrackingEvent {
            timestamp: 0_u32.wrapping_sub(age_us),
            aimpoint: Vector2::zeros(),
            pose,
            aim_pose: pose,
            distance: 2.5,
            screen_id: ScreenId::new(filter.screen_id),
        };
        let kicked: Vec<_> = screen
            .seen
            .iter()
            .map(|point| point + Vector2::new(300.0, 200.0))
            .collect();
        tracker.timeline.reset();
        let list = tracker.calibrations_for_frame(Arc::clone(&screen.stored));
        tracker.observe_with(50_000, &kicked, &[], MarkersReport::UNITS_PER_PX, &list);
        tracker.record_zero(Translation3::identity(), screen.target, Some(&event));
        screen.refine(&mut tracker, 0.0);
        tracker.pending_zero.take()
    };
    let off = follow(0).expect("zero recomputed").angle_to(&expected);
    assert!(off < 1e-3, "{off} rad");
    assert_eq!(follow(200_000), None, "no frame shows that pose");
}

#[test]
fn frames_are_read_with_the_refined_camera_until_the_tracker_is_reset() {
    let screen = MovedMarker4::new();
    let distance = |tracker: &mut DeviceTracker| {
        screen.settle(tracker, &screen.truth);
        tracker.timeline.now().filter.position.z.abs()
    };
    let mut tracker = lite1_tracker();
    let configured = distance(&mut tracker);
    let Intrinsics { fx, fy, cx, cy } = screen.refinement(0.0).intrinsics;
    let longer = Refinement {
        intrinsics: Intrinsics {
            fx: fx * 1.02,
            fy: fy * 1.02,
            cx,
            cy,
        },
        ..screen.refinement(0.0)
    };
    tracker.apply_refinement(SCREEN, &longer, &screen.truth);
    let refined = distance(&mut tracker);
    assert!((refined / configured - 1.02).abs() < 1e-3, "{refined}");

    tracker.reset_tracking();
    assert_eq!(*tracker.near_field(), tracker.cameras.near_field);
    assert!((distance(&mut tracker) / configured - 1.0).abs() < 1e-6);
}

/// Each of these goes on with the stored pattern, where the zero as it was taken is right.
#[test]
fn the_zero_goes_back_when_a_refinement_is_dropped() {
    type DropRefinement = fn(&mut DeviceTracker);
    let screen = MovedMarker4::new();
    let ways: [(&str, DropRefinement); 5] = [
        ("new list", |tracker| tracker.refinement.source = None),
        ("another screen", |tracker| {
            tracker.select_screen_scope(ScreenScope::Automatic);
        }),
        ("new camera settings", |tracker| {
            let near_field = tracker.cameras.near_field.clone();
            tracker.set_cameras(CameraModels {
                near_field,
                ..CameraModels::placeholder()
            });
        }),
        ("reconnect", |tracker| {
            let basis = tracker.take_zero();
            *tracker = lite1_tracker();
            tracker.put_back_zero(basis);
        }),
        ("restart", |tracker| {
            let zero = through_the_file(&tracker.zero_to_save(Isometry3::identity()));
            *tracker = lite1_tracker();
            tracker.put_back_zero(zero.taken.into());
        }),
    ];
    for (name, drop_refinement) in ways {
        let (mut tracker, stored_zero) = screen.zeroed();
        screen.refine(&mut tracker, 0.0);
        let followed = tracker.pending_zero.take().expect("zero recomputed");
        assert!(followed.angle_to(&stored_zero) > 1e-3);
        drop_refinement(&mut tracker);
        screen.settle(&mut tracker, &screen.stored);
        let zero = tracker.pending_zero.take().expect("zero recomputed");
        let off = zero.angle_to(&stored_zero);
        assert!(off < 1e-4, "{name}: {off} rad from the zero that was taken");

        // It still follows the next refinement.
        screen.refine(&mut tracker, 0.0);
        let zero = tracker.pending_zero.take().expect("zero recomputed");
        assert!(zero.angle_to(&followed) < 1e-4, "{name}");
    }
}

fn through_the_file(zero: &SavedZero<ZeroAnchor>) -> SavedZero<ZeroAnchor> {
    let read = json5::from_str(&json5::to_string(zero).unwrap()).unwrap();
    assert_eq!(*zero, read);
    read
}

/// The hub saves the corrected marker too, so the next start has the new pattern and the old zero.
#[test]
fn a_saved_zero_stays_on_target_when_a_marker_is_corrected_after_it() {
    let screen = MovedMarker4::new();
    let (tracker, stored_zero) = screen.zeroed();
    let offset = Isometry3::from_parts(Translation3::identity(), stored_zero);
    let saved = through_the_file(&tracker.zero_to_save(offset));
    assert_eq!(saved.offset, offset);

    let mut tracker = lite1_tracker();
    tracker.put_back_zero(saved.taken.into());
    screen.settle(&mut tracker, &screen.truth);
    let followed = tracker.pending_zero.expect("zero recomputed");
    let (stale, kept) = (
        screen.miss(&tracker, stored_zero),
        screen.miss(&tracker, followed),
    );
    assert!(kept < 1e-3, "followed zero misses by {kept}");
    assert!(stale > 5.0 * kept, "stale zero misses by only {stale}");

    // A zero that is saved before the next aim has the correction as well.
    let saved = tracker.zero_to_save(offset);
    assert_eq!(saved.offset.rotation, followed);
    let mut tracker = lite1_tracker();
    tracker.put_back_zero(saved.taken.into());
    screen.settle(&mut tracker, &screen.truth);
    assert_eq!(tracker.pending_zero, None, "it is right already");
}

#[tokio::test]
async fn a_tracker_starts_with_its_saved_zero_and_how_it_was_taken() {
    let (tracker, zero) = MovedMarker4::new().zeroed();
    let offset = Isometry3::from_parts(Translation3::identity(), zero);
    let zero = tracker.zero_to_save(offset);
    let uuid = [1; 6];
    let saved = SavedSettings {
        zeros: [(uuid, zero.clone())].into(),
        ..SavedSettings::default()
    };
    let context = DeviceTaskContext::new(mpsc::channel(4).0, broadcast::channel(8).0, saved);
    let offsets = context.device_offsets.lock().await;
    assert_eq!(offsets.get(&uuid), Some(&offset));
    let bases = context.zero_bases.lock().await;
    assert_eq!(bases[&uuid].anchor, zero.taken);
}

#[test]
fn a_zero_that_is_put_back_fits_a_refinement_made_in_between() {
    let screen = MovedMarker4::new();
    let (mut tracker, _) = screen.zeroed();
    let basis = tracker.take_zero();
    screen.refine(&mut tracker, 0.0);
    assert_eq!(tracker.pending_zero, None, "nothing to follow");
    tracker.put_back_zero(basis);
    let zero = tracker.pending_zero.take().expect("zero recomputed");
    screen.settle(&mut tracker, &screen.stored);
    let miss = screen.miss(&tracker, zero);
    assert!(miss < 1e-3, "zero misses by {miss}");
}

/// Its markers may have been moved since, so the frame behind the zero proves nothing.
#[test]
fn a_screen_that_is_calibrated_anew_leaves_the_zero_alone() {
    let screen = MovedMarker4::new();
    let (mut tracker, _) = screen.zeroed();
    let mut anew = (*screen.truth).clone();
    anew.get_mut(SCREEN).unwrap().homography.m13 += 0.01;
    screen.settle(&mut tracker, &Arc::new(anew));
    assert_eq!(tracker.pending_zero, None);
    screen.settle(&mut tracker, &screen.truth);
    assert_eq!(tracker.pending_zero, None);
}

/// What a tracker needs to handle events, and where it sends its own.
fn connected(
    calibrations: Arc<Calibrations>,
) -> (Device, DeviceTaskContext, broadcast::Receiver<Event>) {
    let (event_sender, events) = broadcast::channel(8);
    let saved = SavedSettings::default();
    saved.screen_calibrations.store(calibrations);
    let context = DeviceTaskContext::new(mpsc::channel(4).0, event_sender, saved);
    let device = Device {
        uuid: [1; 6],
        transport: Transport::UsbMux,
        control: true,
        dfu: DfuMode::None,
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0, 0, 0],
        events_transport: EventsTransport::Bluetooth,
        events_connected: true,
        product_id: 0,
        name: Device::name_bytes(""),
        netcore_known: false,
        netcore_version: FirmwareVersion::default(),
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
        availability: DeviceAvailability::default(),
    };
    (device, context, events)
}

fn next_aim(events: &mut broadcast::Receiver<Event>) -> Option<TrackingEvent> {
    while let Ok(event) = events.try_recv() {
        if let Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::TrackingEvent(aim))) = event {
            return Some(aim);
        }
    }
    None
}

/// What the camera reports in front of the screen.
fn seen_points(calibrations: &Calibrations) -> [Point2<u16>; 16] {
    let mut points = [Point2::origin(); 16];
    for (slot, seen) in points.iter_mut().zip(seen_from_front(calibrations)) {
        *slot = Point2::new(seen.x.round() as u16, seen.y.round() as u16);
    }
    points
}

/// Motion of a tracker at rest.
fn motion(timestamp: u32, duration_us: u32) -> DeviceStreamEvent {
    let report = ImuReport {
        timestamp,
        duration_us,
        accel: Vector3::new(0.0, 0.0, 9.81),
        gyro: Vector3::zeros(),
    };
    DeviceStreamEvent::Imu(report.into())
}

#[tokio::test]
async fn an_aim_carries_the_time_of_its_pose() {
    let calibrations = edge_calibrations();
    let points = seen_points(&calibrations);
    let mut tracker = lite1_tracker();
    let (device, context, mut events) = connected(calibrations);
    let motion = |timestamp| motion(timestamp, 10_000);
    let frame = |timestamp| DeviceStreamEvent::Markers(MarkersReport { timestamp, points });
    for (event, aim_at) in [
        (motion(10_000), None),
        (frame(6_000), Some(10_000)),
        // Waits for the motion around it.
        (frame(15_000), None),
        (motion(20_000), Some(20_000)),
        // The motion around it is overdue, and then turns up after all.
        (frame(35_000), Some(35_000)),
        (motion(30_000), Some(35_000)),
        (motion(40_000), Some(40_000)),
    ] {
        tracker.handle_reports(&device, vec![event], &context).await;
        let aim = next_aim(&mut events);
        assert_eq!(aim.map(|aim| aim.timestamp), aim_at);
    }
}

#[tokio::test]
async fn frames_go_on_when_motion_stops() {
    let calibrations = edge_calibrations();
    let points = seen_points(&calibrations);
    let mut tracker = lite1_tracker();
    let (device, context, mut events) = connected(calibrations);
    tracker
        .handle_reports(&device, vec![motion(10_000, 10_000)], &context)
        .await;
    // 94 ms at 180 frames a second. The first frame still waits for its motion.
    for (timestamp, aims) in (15_556..=104_452).step_by(5_556).zip(0..) {
        let frame = DeviceStreamEvent::Markers(MarkersReport { timestamp, points });
        tracker.handle_reports(&device, vec![frame], &context).await;
        let aim = next_aim(&mut events).map(|aim| aim.timestamp);
        assert_eq!(aim, (aims > 0).then_some(timestamp));
    }
}

#[tokio::test]
async fn a_frame_waits_for_its_motion_after_a_short_message() {
    let calibrations = edge_calibrations();
    let points = seen_points(&calibrations);
    let mut tracker = lite1_tracker();
    let (device, context, mut events) = connected(calibrations);
    let frame = |timestamp| DeviceStreamEvent::Markers(MarkersReport { timestamp, points });
    for (event, aim_at) in [
        (motion(10_000, 10_000), None),
        (frame(6_000), Some(10_000)),
        // One sample, sent right after a full message.
        (motion(11_000, 1_000), Some(11_000)),
        (frame(13_000), None),
        (motion(17_000, 6_000), Some(17_000)),
    ] {
        tracker.handle_reports(&device, vec![event], &context).await;
        let aim = next_aim(&mut events);
        assert_eq!(aim.map(|aim| aim.timestamp), aim_at);
    }
}

#[tokio::test]
async fn motion_and_the_frame_after_it_give_one_aim() {
    let calibrations = edge_calibrations();
    let points = seen_points(&calibrations);
    let mut tracker = lite1_tracker();
    let (device, context, mut events) = connected(calibrations);
    let frame = |timestamp| DeviceStreamEvent::Markers(MarkersReport { timestamp, points });
    let shot = DeviceStreamEvent::Impact(ImpactReport { timestamp: 15_000 });
    // A link that fell behind sends two frames with their motion, and a shot, in one transfer.
    let behind = vec![
        motion(16_000, 6_000),
        frame(11_500),
        shot,
        motion(22_000, 6_000),
        frame(17_500),
    ];
    for (transfer, expected) in [
        (
            vec![motion(10_000, 10_000), frame(5_500)],
            vec![("aim", 10_000)],
        ),
        (
            behind,
            vec![("aim", 16_000), ("shot", 15_000), ("aim", 22_000)],
        ),
        (vec![motion(27_000, 5_000)], vec![("aim", 27_000)]),
    ] {
        tracker.handle_reports(&device, transfer, &context).await;
        let mut got = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::TrackingEvent(aim))) => {
                    got.push(("aim", aim.timestamp));
                }
                Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::ImpactEvent(shot))) => {
                    got.push(("shot", shot.timestamp));
                }
                _ => {}
            }
        }
        assert_eq!(got, expected);
    }
}

#[tokio::test]
async fn a_tracker_turned_away_from_the_screen_has_no_aim() {
    let calibrations = edge_calibrations();
    let mut tracker = lite1_tracker();
    let seen = seen_from_front(&calibrations);
    tracker.observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &calibrations);
    let (device, context, mut events) = connected(calibrations);

    let solution = tracker.raycast(&device, &context).await;
    tracker.publish_solution(&device, solution, &context);
    let aimed = next_aim(&mut events).expect("aims at the screen");
    assert!((aimed.distance - 2.5).abs() < 0.01, "{}", aimed.distance);

    let half_turn = UnitQuaternion::from_axis_angle(&Vector3::y_axis(), std::f32::consts::PI);
    let mut turned = tracker.timeline.now().clone();
    turned.filter.orientation = half_turn * turned.filter.orientation;
    tracker.timeline = Timeline::new(turned, 0);
    let solution = tracker.raycast(&device, &context).await;
    assert!(solution.poses.is_some(), "the pose is still known");
    tracker.publish_solution(&device, solution, &context);
    assert!(events.is_empty(), "no event without an aim");
}

#[tokio::test]
async fn hints_wait_for_an_initialized_filter() {
    let calibrations = edge_calibrations();
    let all = seen_points(&calibrations);
    let mut tracker = lite1_tracker();
    let (device, context, _events) = connected(calibrations);
    // Three of the six points cannot start the filter, so nothing is matched.
    let mut three = [Point2::origin(); 16];
    three[..3].copy_from_slice(&all[..3]);
    for (points, gives_hint) in [(three, false), (all, true)] {
        let frame = MarkersReport {
            timestamp: 0,
            points,
        };
        tracker
            .handle_reports(&device, vec![DeviceStreamEvent::Markers(frame)], &context)
            .await;
        assert_eq!(tracker.timeline.now().init(), gives_hint);
        assert_eq!(tracker.take_hint().is_some(), gives_hint);
    }
}

#[test]
fn matched_points_skip_empty_slots_and_unknown_indices() {
    let raw = [Point2::new(10.4, 20.6), Point2::new(30.0, 40.0)];
    let matched = [Some(1), None, Some(0), Some(9), None, None];
    assert_eq!(
        matched_report_points(&matched, &raw).as_slice(),
        &[[30, 40], [10, 21]]
    );
}

#[test]
fn refined_optics_move_the_focal_length_and_principal_point_in_p_and_k() {
    let current = RosOpenCvIntrinsics::from_params(12645.0_f32, 0.0, 12645.0, 10240.0, 7680.0);
    let refined = refined_near_field(
        &current,
        &Intrinsics {
            fx: 12898.0,
            fy: 12898.0,
            cx: 10250.0,
            cy: 7670.0,
        },
    )
    .expect("invertible");
    for m in [refined.p.fixed_view::<3, 3>(0, 0).into_owned(), refined.k] {
        assert!((m.m11 - 12898.0).abs() < 0.1 && (m.m22 - 12898.0).abs() < 0.1);
        assert!((m.m13 - 10250.0).abs() < 0.1 && (m.m23 - 7670.0).abs() < 0.1);
    }
}

#[test]
fn first_recovered_report_uses_its_own_motion_duration() {
    let mut tracker = DeviceTracker::new(None);
    assert!(tracker.predict_report(&Motion::from(ImuReport {
        timestamp: 1_000,
        duration_us: 1_000,
        accel: Vector3::z(),
        gyro: Vector3::z(),
    })));
    assert!(tracker.predict_report(&Motion::from(ImuReport {
        timestamp: 91_000,
        duration_us: 10_000,
        accel: Vector3::z(),
        gyro: Vector3::z() * 3.0,
    })));
    let expected = 2.0 * (0.0005_f32).atan() + 0.08 + 2.0 * (0.015_f32).atan();
    assert!((tracker.madgwick.quat.angle() - expected).abs() < 2e-6);
}

#[test]
fn the_tilt_is_right_at_once_after_a_long_gap() {
    let mut tracker = lite1_tracker();
    let held = |timestamp, tilt: &Rotation3<f32>, gyro| {
        Motion::from(ImuReport {
            timestamp,
            duration_us: 10_000,
            accel: tilt.inverse_transform_vector(&Vector3::z()) * 9.81,
            gyro,
        })
    };
    let off = |tracker: &DeviceTracker, tilt: &Rotation3<f32>| {
        gravity_in_sensor_frame(&tracker.orientation)
            .angle(&gravity_in_sensor_frame(tilt))
            .to_degrees()
    };
    let first = Rotation3::from_axis_angle(&Vector3::y_axis(), 0.7);
    assert!(tracker.predict_report(&held(10_000, &first, Vector3::zeros())));
    assert!(off(&tracker, &first) < 0.5, "a tracker needn't start level");

    // It turns fast when the motion stops coming, and holds still long before it is back.
    let turning = Vector3::y() * 200_f32.to_radians();
    assert!(tracker.predict_report(&held(20_000, &first, turning)));
    let later = Rotation3::from_axis_angle(&Vector3::y_axis(), 0.9);
    assert!(tracker.predict_report(&held(530_000, &later, Vector3::zeros())));
    assert!(off(&tracker, &later) < 0.5, "it holds still");

    // A shot right after the next gap says nothing about the tilt.
    let mut recoil = held(1_030_000, &later, Vector3::zeros());
    recoil.mean.accel += Vector3::new(50.0, 0.0, 0.0);
    assert!(tracker.predict_report(&recoil));
    let after_recoil = off(&tracker, &later);
    assert!(after_recoil < 1.0, "{after_recoil} degrees");
    let lowered = Rotation3::from_axis_angle(&Vector3::y_axis(), 0.3);
    assert!(tracker.predict_report(&held(1_040_000, &lowered, Vector3::zeros())));
    assert!(off(&tracker, &lowered) < 0.5, "it is steady again");
}

#[test]
fn gap_prior_retains_initialization_until_confidence_gate_is_exceeded() {
    let calibrations = edge_calibrations();
    let seen = seen_from_front(&calibrations);
    for (gap_ms, remains_initialized) in [(20, true), (50, true), (100, false)] {
        let mut tracker = lite1_tracker();
        tracker.observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &calibrations);
        assert!(tracker.timeline.now().init());
        assert!(tracker.coast(gap_ms * 1_000, gap_ms * 1_000));
        assert!(
            tracker.timeline.now().init(),
            "coasting itself retains initialization"
        );
        let filter = &tracker.timeline.now().filter;
        let attitude_sigma = filter.orientation_uncertainty().max();
        let position_sigma = filter.position_uncertainty().max();
        println!(
            "gap={gap_ms}ms attitude_sigma={}deg position_sigma={position_sigma}m",
            attitude_sigma.to_degrees(),
        );
        if !remains_initialized {
            assert!(attitude_sigma > 10.0_f32.to_radians());
        }
        tracker.timeline.predict(vec![Sample {
            timestamp: (gap_ms + 10) * 1_000,
            accel: Vector3::new(0.0, -9.81, 0.0),
            gyro: Vector3::zeros(),
        }]);
        assert_eq!(
            tracker.timeline.now().init(),
            remains_initialized,
            "{gap_ms}ms"
        );
    }
}

#[test]
fn a_frame_waits_for_its_motion_but_not_for_lost_motion() {
    let mut tracker = lite1_tracker();
    let still = |timestamp| {
        Motion::from(ImuReport {
            timestamp,
            duration_us: 10_000,
            accel: Vector3::z(),
            gyro: Vector3::zeros(),
        })
    };
    assert!(tracker.advance_to(5), "there is no motion to wait for yet");
    let end = 4_000_u32;
    assert!(tracker.predict_report(&still(end)));
    assert!(tracker.advance_to(end.wrapping_sub(6_000)));
    assert!(!tracker.advance_to(end + 9_999), "its motion is on the way");
    assert_eq!(tracker.timeline.timestamp(), end);
    assert!(tracker.advance_to(end + 12_000), "its motion is overdue");
    assert_eq!(tracker.timeline.timestamp(), end + 12_000);
    // The overdue report covers a part that was coasted through. Only the rest is new.
    assert!(tracker.predict_report(&still(end + 10_000)));
    assert_eq!(tracker.timeline.timestamp(), end + 12_000);
    assert!(tracker.predict_report(&still(end + 20_000)));
    assert_eq!(tracker.timeline.timestamp(), end + 20_000);
    assert!(tracker.advance_to(end + 900_000), "motion has stopped");
    assert_eq!(tracker.timeline.timestamp(), end + 20_000);
}

#[test]
fn gravity_turns_with_the_unit_through_motion_that_is_overdue() {
    let mut tracker = lite1_tracker();
    // Pitches up at 300 °/s.
    let rate = Vector3::y() * 300_f32.to_radians();
    let end = 10_000;
    assert!(tracker.predict_report(&Motion::from(ImuReport {
        timestamp: end,
        duration_us: 10_000,
        accel: Vector3::z(),
        gyro: rate,
    })));
    let frame = end + 40_000;
    assert!(tracker.advance_to(frame));
    assert_eq!(tracker.timeline.timestamp(), frame);
    for taken in [frame, end + 15_000, end, end - 5_000] {
        let seconds = (f64::from(taken) - f64::from(end)) as f32 * 1e-6;
        let turned = tracker.orientation * Rotation3::from_scaled_axis(rate * seconds);
        let off = tracker
            .gravity_at(taken)
            .angle(&gravity_in_sensor_frame(&turned))
            .to_degrees();
        assert!(off < 0.1, "{off} degrees at {taken}");
    }
}

#[test]
fn non_finite_reports_are_dropped_and_clock_jumps_reanchor() {
    let mut tracker = DeviceTracker::new(None);
    let mut report = ImuReport {
        timestamp: u32::MAX - 999,
        duration_us: 1_000,
        accel: Vector3::z(),
        gyro: Vector3::z(),
    };
    assert!(tracker.predict_report(&report.into()));
    let before = tracker.madgwick.quat;
    report.timestamp = 0;
    report.gyro.x = f32::NAN;
    assert!(!tracker.predict_report(&report.into()));
    assert_eq!(tracker.madgwick.quat, before);
    report.gyro.x = 0.0;
    assert!(tracker.predict_report(&report.into()));
    assert!((tracker.madgwick.quat.angle() - 4.0 * (0.0005_f32).atan()).abs() < 2e-6);

    let anchored = tracker.madgwick.quat;
    report.timestamp = 500;
    assert!(
        tracker.predict_report(&report.into()),
        "overlap re-anchors instead of stalling"
    );
    assert_eq!(tracker.prev_imu_timestamp, Some(500));
    assert_eq!(tracker.madgwick.quat, anchored);
    report.timestamp = 500 + (1 << 31);
    assert!(
        tracker.predict_report(&report.into()),
        "long jump re-anchors instead of stalling"
    );
    report.timestamp += 1_000;
    assert!(tracker.predict_report(&report.into()));
    assert!((tracker.madgwick.quat.angle() - 6.0 * (0.0005_f32).atan()).abs() < 2e-6);
}
