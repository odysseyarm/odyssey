//! Per-unit tracking: turns sensor reports into the events clients see.
//!
//! IMU reports drive the ESKF's prediction and re-solve the pose. Marker reports are matched
//! to the screen's marker pattern by the ESKF (`odyssey_cv::foveated`). Two things hang off a
//! match:
//!
//! - Marker hints. The matched positions go back to lite1 firmware (`marker_hint_sender.rs`) so
//!   its exposure controller measures only real markers. `odyssey_cv::exposure` describes the
//!   whole loop: sensor, firmware exposure controller, `MarkersReport`, ESKF match, hint.
//! - Calibration refinement. Matched frames feed a `CalibrationEstimator`
//!   (`odyssey_cv::dynamic_calibration`) that can improve the near-field camera and the marker
//!   positions for this connection. See the second `impl DeviceTracker` block.
//!
//! Units: each sensor reports on its own grid, and the camera model in the unit's settings is
//! stated on that grid. Pixel-based thresholds need the grid scale, which
//! `MarkersReport::UNITS_PER_PX` (1/64 px, lite1) and `CombinedMarkersReport::UNITS_PER_PX`
//! (PAJ7025) provide. Hint positions are in report units as received, not converted.

use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use ahrs::Ahrs as _;
use arrayvec::ArrayVec;
use nalgebra::{
    Isometry3, Matrix2, Matrix3, Matrix3x1, Point2, Point3, Rotation3, Translation3,
    UnitQuaternion, UnitVector3, Vector2, Vector3,
};
use odyssey_autocalib::session::{Correction, MovedMarker, load_calibration, save_correction};
use odyssey_common::{MarkerPower, ScreenId, ros_opencv_intrinsics_type_convert};
use odyssey_cv::dynamic_calibration::{CalibrationEstimator, Intrinsics, MARKERS, Refinement};
use odyssey_cv::foveated::{
    FoveatedAimpointState, GapNoise, Marker, MarkerMatching,
    identify_markers_from_screen_calibration,
};
use odyssey_cv::timeline::{Sample, Timeline};
use odyssey_cv::{helpers as ats_helpers, to_normalized_image_coordinates, undistort_points};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{
    BatteryEvent, DeviceEventKind, ImpactEvent, ImuEvent, Pose, TrackingEvent,
};
use odyssey_protocol::MarkersReport;
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_usb::device::GeneralSettings;
use opencv_ros_camera::RosOpenCvIntrinsics;
use tokio::sync::mpsc;
use tracing::{info, trace};

use super::context::{Calibrations, DeviceTaskContext};
use super::marker_hint_sender::MarkerHintSender;
use super::messages::DeviceTaskMessage;
use super::sensor_streams::{DeviceStreamEvent, Motion};

mod unmatched;
use unmatched::UnmatchedFrames;

/// Madgwick filter sample period before the real one is measured, and its gain.
const MADGWICK_INITIAL_SAMPLE_PERIOD_S: f32 = 1.0 / 100.0;
const MADGWICK_BETA: f32 = 0.1;

// shortcut: an uncalibrated prior for handheld motion while coasting across an IMU gap. Fit
// it against motion recordings with injected gaps before release.
const IMU_GAP_NOISE: GapNoise = GapNoise {
    acceleration_psd: 100.0,
    angular_rate_variance: 0.25,
    angular_acceleration_psd: 100.0,
};

/// The most time that one motion message can cover: 12 samples of an ATS VM.
const MAX_MOTION_US: u32 = 15_000;

/// Without motion for this long, the attitude is too uncertain to coast on.
pub(super) const MAX_COAST_US: u32 = 100_000;

/// How long ago the pose of a zero can be: the longest shot delay, and the way to an app and back.
const MAX_ZERO_AGE_US: u32 = 1_500_000;

const STANDARD_GRAVITY: f32 = 9.806_65;

/// How far from [`STANDARD_GRAVITY`] the accelerometer can be while it shows the tilt. More than
/// this is a jolt or a swing.
const STEADY_ACCEL: f32 = 0.05 * STANDARD_GRAVITY;

/// Optics of one unit: both cameras and the transform between them.
#[derive(Debug)]
pub(super) struct CameraModels {
    near_field: RosOpenCvIntrinsics<f32>,
    wide_field: RosOpenCvIntrinsics<f32>,
    stereo_iso: Isometry3<f32>,
}

impl CameraModels {
    /// Placeholder optics for a unit whose config could not be read yet. No aim comes from them.
    fn placeholder() -> Self {
        Self {
            near_field: RosOpenCvIntrinsics::from_params(1.0, 0.0, 1.0, 0.0, 0.0),
            wide_field: RosOpenCvIntrinsics::from_params(1.0, 0.0, 1.0, 0.0, 0.0),
            stereo_iso: Isometry3::identity(),
        }
    }

    pub(super) fn from_settings(settings: &GeneralSettings) -> Self {
        Self {
            near_field: settings.camera_model_nf.clone(),
            wide_field: settings.camera_model_wf.clone(),
            stereo_iso: settings.stereo_iso,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Camera {
    Pag7665qn,
    /// Two of them, on legacy units.
    Paj7025,
}

impl Camera {
    fn units_per_px(self) -> f64 {
        match self {
            Self::Pag7665qn => MarkersReport::UNITS_PER_PX,
            Self::Paj7025 => CombinedMarkersReport::UNITS_PER_PX,
        }
    }
}

/// What the cameras saw at one time.
#[derive(Debug)]
struct Frame {
    /// The middle of the exposure on the motion sensor's clock, in microseconds.
    timestamp: u32,
    camera: Camera,
    near_points: Vec<Point2<f32>>,
    wide_points: Vec<Point2<f32>>,
}

impl From<&MarkersReport> for Frame {
    fn from(report: &MarkersReport) -> Self {
        Self {
            timestamp: report.timestamp,
            camera: Camera::Pag7665qn,
            near_points: detected_points(&report.points),
            wide_points: Vec::new(),
        }
    }
}

impl From<&CombinedMarkersReport> for Frame {
    fn from(report: &CombinedMarkersReport) -> Self {
        Self {
            timestamp: report.timestamp,
            camera: Camera::Paj7025,
            near_points: detected_points(&report.nf_points),
            wide_points: detected_points(&report.wf_points),
        }
    }
}

/// Turns one unit's sensor reports into tracking events. Owned by the unit's handler task,
/// so the filter state lives exactly as long as the connection does.
pub(super) struct DeviceTracker {
    pub(super) timeline: Timeline,
    /// Frames from after the latest motion report.
    waiting: VecDeque<Frame>,
    prev_imu_timestamp: Option<u32>,
    /// The longest time that a motion message has covered. Messages that come with a frame are
    /// shorter than the ones between frames.
    motion_interval_us: u32,
    previous_gyro: Vector3<f32>,
    /// The orientation's tilt is unknown until the accelerometer shows it.
    tilt_lost: bool,
    /// The latest accelerometer sample, in m/s².
    accel: Vector3<f32>,
    madgwick: ahrs::Madgwick<f32>,
    orientation: Rotation3<f32>,
    /// As configured. [`Self::near_field`] is the near-field camera in use.
    cameras: CameraModels,
    /// Whether `cameras` are the unit's own.
    has_cameras: bool,
    refinement: NearFieldRefinement,
    hints: MarkerHintSender,
    /// Expected brightness of the markers the filter tracks (`MarkerHint::brightness`), from the
    /// screen's marker power and the distance to its markers. Zero until the filter tracks.
    marker_brightness: u32,
    screen_scope: ScreenScope,
    corrected_screen: Option<ScreenId>,
    /// The frames that gave a pose, for a zero that is taken from one of them. The newest is last.
    seen_frames: VecDeque<SeenFrame>,
    zero_anchor: Option<ZeroAnchor>,
    /// Zero rotation recomputed after a refinement, written to the offsets on the next raycast.
    pending_zero: Option<UnitQuaternion<f32>>,
    unmatched: UnmatchedFrames,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScreenScope {
    /// Every screen with the first marker power any screen has.
    #[default]
    Automatic,
    Screens(ScreenSet),
    Inactive,
}

impl ScreenScope {
    fn screens(self, screens: &Calibrations) -> ScreenSet {
        match self {
            Self::Automatic => [MarkerPower::Low, MarkerPower::High]
                .into_iter()
                .map(|power| {
                    screens
                        .iter()
                        .filter(|(_, screen)| screen.marker_power == power)
                        .map(|(id, _)| id)
                        .collect::<ScreenSet>()
                })
                .find(|set| *set != ScreenSet::default())
                .unwrap_or_default(),
            Self::Screens(set) => set,
            Self::Inactive => ScreenSet::default(),
        }
    }
}

/// Screen ids, one bit each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ScreenSet(u8);

const _: () = assert!(ScreenId::COUNT <= 8, "every screen id has a bit");

impl ScreenSet {
    fn contains(self, id: ScreenId) -> bool {
        1_u8.checked_shl(id.get().into())
            .is_some_and(|bit| self.0 & bit != 0)
    }
}

impl FromIterator<ScreenId> for ScreenSet {
    fn from_iter<T: IntoIterator<Item = ScreenId>>(iter: T) -> Self {
        Self(iter.into_iter().fold(0, |set, id| {
            set | 1_u8.checked_shl(id.get().into()).unwrap_or(0)
        }))
    }
}

/// One near-field frame as reported, with the filter's match and the gravity direction.
#[derive(Debug, Clone)]
struct SeenFrame {
    timestamp: u32,
    screen_id: ScreenId,
    near_points: Vec<Point2<f32>>,
    matched: [Option<usize>; MARKERS],
    gravity: UnitVector3<f32>,
}

/// What the camera saw when the user zeroed. When the optics or marker pattern in use change, this
/// frame is solved again, and the zero follows the change in pose, so the zero point stays on
/// target without zeroing again.
#[derive(Debug)]
struct ZeroAnchor {
    screen_id: ScreenId,
    frame: SeenFrame,
    pose: Isometry3<f32>,
    /// The pose that `frame` alone gave when the zero was taken. Every later solve is compared with
    /// this one, so changes don't add up and going back gives the same zero again.
    solved: Isometry3<f32>,
    translation: Translation3<f32>,
    target: Point2<f32>,
    /// The optics and pattern the zero is right for.
    camera: RosOpenCvIntrinsics<f32>,
    screen: odyssey_common::ScreenCalibration<f32>,
}

/// How the zero in use was taken, which goes with it when it is replaced and put back.
#[derive(Debug)]
pub(super) struct ZeroBasis {
    anchor: Option<ZeroAnchor>,
    pending: Option<UnitQuaternion<f32>>,
}

/// A zero that was replaced, with what the tracker knew about how it was taken.
#[derive(Debug)]
pub(super) struct ReplacedZero {
    pub(super) offset: Option<Isometry3<f32>>,
    pub(super) basis: ZeroBasis,
}

#[cfg(all(test, feature = "sim"))]
impl ZeroBasis {
    pub(super) const fn moved_to(rotation: UnitQuaternion<f32>) -> Self {
        Self {
            anchor: None,
            pending: Some(rotation),
        }
    }
}

/// What this connection has learned about its near-field camera and the marker pattern.
/// The optics are never persisted. A marker shift that two independent accepted solves confirm
/// is saved to the screen calibration, which reloads the server's list and starts this state
/// afresh. The solves are independent because every accepted solve drops its estimator, so the
/// next one starts with an empty frame set. They confirm a shift when each pins the marker to
/// [`SAVE_MAX_SD_M`], their shifts pass a χ² test against the sum of their covariances, and the
/// second solve took a share of its frames from viewing directions the first never saw.
#[derive(Debug, Default)]
struct NearFieldRefinement {
    /// The server's list this state was built against, compared by pointer.
    source: Option<Arc<Calibrations>>,
    /// The screens that the tracker follows, `None` if it follows all of [`Self::source`].
    scoped: Option<Arc<Calibrations>>,
    accepted: Option<AcceptedRefinement>,
    /// Collects frames until it can solve. Dropped after each accepted refinement and replaced
    /// when the tracked screen changes.
    estimator: Option<Box<ScreenEstimator>>,
    /// What the latest accepted solve found for each marker it flagged as moved, waiting for a
    /// later solve to confirm it.
    sightings: [Option<Sighting>; MARKERS],
    /// A confirmed correction for the async caller to write.
    pending_save: Option<(odyssey_common::ScreenCalibration<f32>, Correction)>,
}

/// What the latest accepted estimate put in place of the unit's configuration.
#[derive(Debug)]
struct AcceptedRefinement {
    near_field: RosOpenCvIntrinsics<f32>,
    /// [`NearFieldRefinement::source`] with the accepted marker positions.
    calibrations: Arc<Calibrations>,
}

/// One accepted solve's finding about a marker: its shift from the stored pattern, the
/// covariance of that shift, and the viewing-direction bins its frames covered.
#[derive(Debug)]
struct Sighting {
    shift: Vector2<f64>,
    covariance: Matrix2<f64>,
    views: HashSet<(i32, i32)>,
}

/// Largest marker shift saved automatically. A larger one means the screen or a marker really
/// moved, and the calibration wizard is the right fix.
const SAVE_MAX_SHIFT_M: f64 = 0.03;
/// Each solve must pin the marker's offset to this sd along its worst axis.
const SAVE_MAX_SD_M: f64 = 0.001;
/// 99% point of χ² with 2 degrees of freedom: the shifts of two solves are consistent when
/// their difference is within it, measured against the summed covariances.
const SAVE_CHI2_99: f64 = 9.21;
/// Share of the later solve's frames that must lie in viewing-direction bins the earlier solve
/// has no frames in.
const SAVE_NEW_VIEW_SHARE: f64 = 0.2;
/// Width of a viewing-direction bin in azimuth and in elevation.
const VIEW_BIN_RAD: f64 = 2.0 * std::f64::consts::PI / 180.0;

/// The bin of a viewing direction (screen coordinates, the screen normal along z): its
/// azimuth and elevation in [`VIEW_BIN_RAD`] steps.
fn view_bin(direction: &Vector3<f64>) -> (i32, i32) {
    let azimuth = direction.x.atan2(direction.z);
    let elevation = direction.y.clamp(-1.0, 1.0).asin();
    (
        (azimuth / VIEW_BIN_RAD).floor() as i32,
        (elevation / VIEW_BIN_RAD).floor() as i32,
    )
}

/// A calibration estimator and the screen whose pattern it models.
#[derive(Debug)]
struct ScreenEstimator {
    screen_id: ScreenId,
    estimator: CalibrationEstimator,
}

/// Where the unit points on the screen, and how far away it is.
struct Aim {
    aimpoint: Vector2<f32>,
    distance: f32,
}

/// The tracker and its zeroed sight line, in the client's convention.
struct Poses {
    tracker: Pose,
    sight: Pose,
}

/// Outcome of one raycast against the screen calibrations.
struct RaycastSolution {
    poses: Option<Poses>,
    aim: Option<Aim>,
    screen_id: ScreenId,
}

impl DeviceTracker {
    pub(super) fn new(settings: Option<&GeneralSettings>) -> Self {
        let cameras = settings.map_or_else(CameraModels::placeholder, CameraModels::from_settings);
        Self {
            timeline: Timeline::new(FoveatedAimpointState::new(), 0),
            waiting: VecDeque::new(),
            prev_imu_timestamp: None,
            motion_interval_us: 0,
            previous_gyro: Vector3::zeros(),
            tilt_lost: true,
            accel: Vector3::zeros(),
            madgwick: ahrs::Madgwick::<f32>::new(MADGWICK_INITIAL_SAMPLE_PERIOD_S, MADGWICK_BETA),
            orientation: Rotation3::identity(),
            has_cameras: settings.is_some(),
            cameras,
            refinement: NearFieldRefinement::default(),
            hints: MarkerHintSender::default(),
            marker_brightness: 0,
            screen_scope: ScreenScope::Automatic,
            corrected_screen: None,
            seen_frames: VecDeque::new(),
            zero_anchor: None,
            pending_zero: None,
            unmatched: UnmatchedFrames::default(),
        }
    }

    /// Where marker hints go. Without one the tracker only tracks.
    pub(super) fn set_hint_sink(&mut self, sink: mpsc::WeakSender<DeviceTaskMessage>) {
        self.hints.set_sink(sink);
    }

    /// Remembers the frame behind a zero just taken at `target` with `translation`, from the pose
    /// in `event` or else from the current one.
    pub(super) fn record_zero(
        &mut self,
        translation: Translation3<f32>,
        target: Point2<f32>,
        event: Option<&TrackingEvent>,
    ) {
        self.pending_zero = None;
        self.zero_anchor = self.anchor_zero(translation, target, event);
    }

    fn anchor_zero(
        &self,
        translation: Translation3<f32>,
        target: Point2<f32>,
        event: Option<&TrackingEvent>,
    ) -> Option<ZeroAnchor> {
        let (screen_id, pose, frame) = if let Some(event) = event {
            // The tracker has moved since, for one from the recoil of the shot that zeroed it.
            let frame = self.seen_frames.iter().rev().find(|frame| {
                event.timestamp.wrapping_sub(frame.timestamp) <= MAX_COAST_US
                    && frame.screen_id == event.screen_id
            })?;
            (frame.screen_id, tracker_pose(event), frame)
        } else {
            let filter = self.timeline.now();
            let pose = Isometry3::from_parts(
                filter.filter.position.coords.into(),
                filter.filter.orientation,
            );
            (
                ScreenId::new(filter.screen_id),
                pose,
                self.seen_frames.back()?,
            )
        };
        let frame = frame.clone();
        let camera = self.near_field().clone();
        let screen = self.screen_in_use(screen_id)?.clone();
        Some(ZeroAnchor {
            screen_id,
            solved: frame.solve(&camera, &screen)?,
            frame,
            pose,
            translation,
            target,
            camera,
            screen,
        })
    }

    /// The zero was cleared or replaced by a saved one, so no refinement may adjust it.
    /// Returns what [`Self::put_back_zero`] needs to bring it back.
    pub(super) fn take_zero(&mut self) -> ZeroBasis {
        ZeroBasis {
            anchor: self.zero_anchor.take(),
            pending: self.pending_zero.take(),
        }
    }

    pub(super) fn put_back_zero(&mut self, basis: ZeroBasis) {
        self.zero_anchor = basis.anchor;
        self.pending_zero = basis.pending;
        self.move_zero_with_optics();
    }

    /// Whether the unit's own camera models are known.
    pub(super) fn has_cameras(&self) -> bool {
        self.has_cameras
    }

    pub(super) fn set_cameras(&mut self, cameras: CameraModels) {
        self.has_cameras = true;
        self.cameras = cameras;
        self.refinement = NearFieldRefinement::default();
    }

    /// The near-field camera in use: the refined one, or else the configured one.
    fn near_field(&self) -> &RosOpenCvIntrinsics<f32> {
        match &self.refinement.accepted {
            Some(accepted) => &accepted.near_field,
            None => &self.cameras.near_field,
        }
    }

    fn reset_tracking(&mut self) {
        self.seen_frames.clear();
        self.timeline.reset();
        self.refinement = NearFieldRefinement::default();
    }

    pub(super) fn screen_scope(&self) -> ScreenScope {
        self.screen_scope
    }

    pub(super) fn select_screen_scope(&mut self, scope: ScreenScope) {
        self.screen_scope = scope;
        self.corrected_screen = None;
        self.reset_tracking();
        self.marker_brightness = 0;
    }

    pub(super) fn checked_screen(&self) -> Option<ScreenId> {
        self.corrected_screen
    }

    pub(super) fn confirms_screen(&self, screen_id: ScreenId, screens: &Calibrations) -> bool {
        let Some((calibration, frame)) = screens.get(screen_id).zip(self.seen_frames.back()) else {
            return false;
        };
        let markers = build_markers_from_points(&frame.near_points, self.near_field(), None);
        let points: ArrayVec<_, 16> = markers.iter().map(|marker| marker.position).collect();
        identify_markers_from_screen_calibration(&points, frame.gravity, calibration, 0.0).is_some()
    }

    /// Processes the reports of one transfer and publishes the resulting events. Motion and a
    /// frame right after it give one aim, as the frame corrects the one from the motion.
    pub(super) async fn handle_reports(
        &mut self,
        device: &Device,
        reports: Vec<DeviceStreamEvent>,
        context: &DeviceTaskContext,
    ) {
        self.corrected_screen = None;
        let mut aim_changed = false;
        let mut reports = reports.into_iter().peekable();
        while let Some(report) = reports.next() {
            aim_changed |= self.handle_report(device, report, context);
            if aim_changed && !reports.peek().is_some_and(DeviceStreamEvent::is_frame) {
                let solution = self.raycast(device, context).await;
                self.publish_solution(device, solution, context);
                aim_changed = false;
            }
        }
    }

    /// Processes one report. Returns whether it changed the aim.
    fn handle_report(
        &mut self,
        device: &Device,
        event: DeviceStreamEvent,
        context: &DeviceTaskContext,
    ) -> bool {
        trace!(
            "handle_stream_event for device {:02x?}: {}",
            device.uuid,
            event.name()
        );
        match event {
            DeviceStreamEvent::Imu(report) => return self.on_imu(device, &report, context),
            DeviceStreamEvent::Impact(report) => {
                context.emit_device_event(
                    device,
                    DeviceEventKind::ImpactEvent(ImpactEvent {
                        timestamp: report.timestamp,
                    }),
                );
            }
            DeviceStreamEvent::Battery(report) => {
                trace!(
                    "Battery event dispatched for {:02x?}: {}% charging={}",
                    device.uuid, report.percent, report.charging
                );
                context.emit_device_event(
                    device,
                    DeviceEventKind::BatteryEvent(BatteryEvent {
                        percent: report.percent,
                        charging: report.charging,
                    }),
                );
            }
            DeviceStreamEvent::LegacyCombinedMarkers(report) => {
                return self.on_frame(device, (&report).into(), context);
            }
            DeviceStreamEvent::Markers(report) => {
                return self.on_frame(device, (&report).into(), context);
            }
        }
        false
    }

    fn predict_report(&mut self, motion: &Motion) -> bool {
        let report = &motion.mean;
        if report.duration_us >= 1 << 31
            || !report
                .accel
                .iter()
                .chain(report.gyro.iter())
                .all(|v| v.is_finite())
        {
            return false;
        }
        self.accel = report.accel;
        self.motion_interval_us = self
            .motion_interval_us
            .max(report.duration_us.min(MAX_MOTION_US));
        let start = report.timestamp.wrapping_sub(report.duration_us);
        let gap_us = if let Some(previous) = self.prev_imu_timestamp {
            let elapsed = report.timestamp.wrapping_sub(previous);
            elapsed
                .checked_sub(report.duration_us)
                .filter(|_| elapsed < 1 << 31)
        } else {
            let filter = self.timeline.now().clone();
            self.timeline = Timeline::new(filter, start);
            // Until it is steady, any reading is better than none.
            self.level();
            Some(0)
        };
        let coasted = gap_us.is_some_and(|gap_us| gap_us == 0 || self.coast(start, gap_us));
        if !coasted {
            // Unknown elapsed time: rejecting forever would stall on a clock jump.
            tracing::warn!(
                timestamp = report.timestamp,
                "IMU timeline discontinuity; restarting tracking"
            );
            self.timeline = Timeline::new(FoveatedAimpointState::new(), report.timestamp);
            self.waiting.clear();
            self.prev_imu_timestamp = Some(report.timestamp);
            self.previous_gyro = report.gyro;
            self.tilt_lost = true;
            return true;
        }
        if self.tilt_lost && (self.accel.norm() - STANDARD_GRAVITY).abs() < STEADY_ACCEL {
            self.level();
            self.tilt_lost = false;
        }
        if report.duration_us != 0 {
            // Same axis ordering as the vision module (negated xzy).
            let samples = motion.samples.iter().map(|sample| Sample {
                timestamp: sample.timestamp,
                accel: -sample.accel.xzy(),
                gyro: -sample.gyro.xzy(),
            });
            self.timeline.predict(samples.collect());
            *self.madgwick.sample_period_mut() = report.duration_us as f32 * 1e-6;
            let _ = self.madgwick.update_imu(&report.gyro, &report.accel);
        }
        self.prev_imu_timestamp = Some(report.timestamp);
        self.previous_gyro = report.gyro;
        self.orientation = self.madgwick.quat.to_rotation_matrix();
        true
    }

    /// Coasts through the `gap_us` of missing motion up to `end`.
    fn coast(&mut self, end: u32, gap_us: u32) -> bool {
        if !self.coast_timeline(end) {
            return false;
        }
        if gap_us > MAX_COAST_US {
            self.tilt_lost = true;
        } else {
            let seconds = gap_us as f32 * 1e-6;
            self.madgwick.quat *= UnitQuaternion::from_scaled_axis(self.previous_gyro * seconds);
        }
        true
    }

    /// Takes the tilt from the accelerometer alone and keeps the heading. The Madgwick filter
    /// would need seconds to turn there.
    fn level(&mut self) {
        let up = self.madgwick.quat.inverse_transform_vector(&Vector3::z());
        if let Some(turn) = UnitQuaternion::rotation_between(&self.accel, &up) {
            self.madgwick.quat *= turn;
        }
    }

    fn coast_timeline(&mut self, end: u32) -> bool {
        let gyro = -self.previous_gyro.xzy();
        match self.timeline.predict_gap(gyro, end, IMU_GAP_NOISE) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(?error, "Rejected IMU gap prediction");
                false
            }
        }
    }

    /// Moves the filter up to `timestamp`, by coasting if the motion is overdue. Returns `false`
    /// and changes nothing while that motion is still on its way.
    fn advance_to(&mut self, timestamp: u32) -> bool {
        let Some(motion_end) = self.prev_imu_timestamp else {
            return true;
        };
        if self.timeline.covers(timestamp) {
            return true;
        }
        // The newest frame shows how long motion has been missing.
        let newest = self
            .waiting
            .back()
            .map_or(timestamp, |frame| frame.timestamp);
        if newest.wrapping_sub(motion_end) < self.motion_interval_us {
            return false;
        }
        // The message that should have come first is late or lost. The filter takes what is left
        // of it if it still comes.
        if timestamp.wrapping_sub(motion_end) <= MAX_COAST_US {
            self.coast_timeline(timestamp);
        }
        true
    }

    /// The direction of gravity at `timestamp`, in the sensor's frame.
    fn gravity_at(&self, timestamp: u32) -> UnitVector3<f32> {
        // The timeline can have coasted past the latest motion, which `orientation` belongs to.
        let coasted_us = self.prev_imu_timestamp.map_or(0, |motion_end| {
            self.timeline.timestamp().wrapping_sub(motion_end)
        });
        let turn = Rotation3::from_scaled_axis(self.previous_gyro * (coasted_us as f32 * 1e-6));
        let now = gravity_in_sensor_frame(&(self.orientation * turn));
        self.timeline.gravity_at(timestamp, now)
    }

    /// Moves the filter through `motion`. Returns whether it did.
    fn on_imu(&mut self, device: &Device, motion: &Motion, context: &DeviceTaskContext) -> bool {
        if !self.predict_report(motion) {
            return false;
        }
        let report = &motion.mean;

        context.emit_device_event(
            device,
            DeviceEventKind::ImuEvent(ImuEvent {
                timestamp: report.timestamp,
                accel: report.accel,
                gyro: report.gyro,
                euler_angles: Vector3::zeros(),
            }),
        );

        self.observe_waiting(device, context);
        true
    }

    /// Queues `frame`. Returns whether the filter used it or one before it.
    fn on_frame(&mut self, device: &Device, frame: Frame, context: &DeviceTaskContext) -> bool {
        self.waiting.push_back(frame);
        self.observe_waiting(device, context)
    }

    /// Corrects the filter with the frames whose motion is known. Returns whether there was one.
    fn observe_waiting(&mut self, device: &Device, context: &DeviceTaskContext) -> bool {
        let mut observed = false;
        while let Some(timestamp) = self.waiting.front().map(|frame| frame.timestamp)
            && self.advance_to(timestamp)
            && let Some(frame) = self.waiting.pop_front()
        {
            self.observe_frame(device, &frame, context);
            observed = true;
        }
        observed
    }

    fn observe_frame(&mut self, device: &Device, frame: &Frame, context: &DeviceTaskContext) {
        let wide_markers = build_markers_from_points(
            &frame.wide_points,
            &self.cameras.wide_field,
            Some(&self.cameras.stereo_iso),
        );
        // Without motion there is no clock to place the frame on.
        let timestamp = match self.prev_imu_timestamp {
            Some(_) => frame.timestamp,
            None => self.timeline.timestamp(),
        };
        let calibrations = self.calibrations_for_frame(context.screen_calibrations.load());
        let matched = self.observe_with(
            timestamp,
            &frame.near_points,
            &wide_markers,
            frame.camera.units_per_px(),
            &calibrations,
        );
        self.save_pending_correction(context);
        if frame.camera == Camera::Pag7665qn {
            self.log_unmatched(device, timestamp, &frame.near_points, context);
            // Only a tracking filter yields enough matched points; otherwise the sender holds
            // back and the firmware's hint expires on its own.
            self.hints
                .send(Instant::now(), &matched, self.marker_brightness);
        }
    }

    /// Logs what the matcher got when enough markers to start are in view and the filter has no
    /// pose, so a log is enough to repeat the match offline.
    fn log_unmatched(
        &mut self,
        device: &Device,
        timestamp: u32,
        near_points: &[Point2<f32>],
        context: &DeviceTaskContext,
    ) {
        // One marker can be missing.
        let unmatched = near_points.len() >= MARKERS - 1 && !self.timeline.at_frame().init();
        let Some(elapsed) = self.unmatched.record(unmatched, Instant::now()) else {
            return;
        };
        let calibrations = self.calibrations_for_frame(context.screen_calibrations.load());
        if calibrations.is_empty() {
            return;
        }
        let camera = self.near_field();
        let markers = build_markers_from_points(near_points, camera, None);
        let gravity = self.gravity_at(timestamp);
        tracing::warn!(
            uuid = ?device.uuid,
            points = ?near_points.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>(),
            gravity = ?gravity.as_slice(),
            accel = ?self.accel.as_slice(),
            gyro = ?self.previous_gyro.as_slice(),
            camera = ?[camera.p.m11, camera.p.m22, camera.p.m13, camera.p.m23],
            refined = self.refinement.accepted.is_some(),
            screens = ?calibrations.iter().map(|(id, _)| id.get()).collect::<Vec<_>>(),
            "Markers in view but no tracking for {:.1} s: {}",
            elapsed.as_secs_f32(),
            unmatched::reason(
                &markers,
                gravity,
                self.accel,
                &calibrations,
                self.sees_other_screens()
            ),
        );
    }

    /// Writes a confirmed marker correction off the device task. The hub's screen watcher
    /// reloads the file, so every tracker on that screen picks it up.
    fn save_pending_correction(&mut self, context: &DeviceTaskContext) {
        let Some((corrected, correction)) = self.refinement.pending_save.take() else {
            return;
        };
        let Some(dir) = context.screens_dir.clone() else {
            return;
        };
        let screens = context.screen_calibrations.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = crate::screen_watch::lock_calibrations_blocking();
            if !corrects_current(&dir, &screens.load(), &correction) {
                return;
            }
            match save_correction(&dir, &corrected, &correction) {
                Ok(path) => info!(
                    "Saved marker correction for screen {}: {:?} to {}",
                    correction.screen_id.get(),
                    correction.moved,
                    path.display()
                ),
                Err(error) => tracing::warn!(
                    "Could not save marker correction for screen {}: {error}",
                    correction.screen_id.get()
                ),
            }
        });
    }

    /// Feeds one frame to the filter, then, if the filter is tracking, gives the matched
    /// near-field markers to the calibration estimator.
    ///
    /// `units_per_px` is the reporting sensor's grid units per native pixel. Returns the report
    /// coordinates of the markers the filter matched to the pattern.
    fn observe_with(
        &mut self,
        timestamp: u32,
        near_points: &[Point2<f32>],
        wide_markers: &[Marker],
        units_per_px: f64,
        calibrations: &Calibrations,
    ) -> ArrayVec<[u16; 2], MARKERS> {
        let near_markers = build_markers_from_points(near_points, self.near_field(), None);
        let gravity = self.gravity_at(timestamp);
        let Some(observed) = self.timeline.observe_markers(
            timestamp,
            &near_markers,
            wide_markers,
            gravity,
            calibrations.for_cv(),
            self.sees_other_screens(),
        ) else {
            return ArrayVec::new();
        };
        let filter = self.timeline.at_frame();
        if !filter.init() {
            return ArrayVec::new();
        }
        let screen_id = ScreenId::new(filter.screen_id);
        let Some(calibration) = calibrations.get(screen_id) else {
            return ArrayVec::new();
        };
        let matched = filter
            .match_markers_from_eskf(&near_markers, &[], &calibration.object_points)
            .nf;
        self.marker_brightness = odyssey_protocol::marker_hint::brightness_units(
            calibration.marker_brightness(&filter.filter.position.coords),
        );
        if observed && matched.iter().all(Option::is_some) {
            self.corrected_screen = Some(screen_id);
        }
        self.seen_frames
            .retain(|frame| timestamp.wrapping_sub(frame.timestamp) <= MAX_ZERO_AGE_US);
        self.seen_frames.push_back(SeenFrame {
            timestamp,
            screen_id,
            near_points: near_points.to_vec(),
            matched,
            gravity,
        });
        self.feed_estimator(
            screen_id,
            &matched,
            &near_markers,
            units_per_px,
            calibrations,
        );
        matched_report_points(&matched, near_points)
    }

    /// How far each marker of a frame at `timestamp` is from where the filter expects it, in the
    /// picture at a distance of 1. `None` unless the filter has a pose at that time.
    #[cfg(feature = "tracking-regression")]
    pub(super) fn marker_errors(
        &self,
        timestamp: u32,
        near_points: [Point2<u16>; 16],
    ) -> Option<[Option<Vector2<f32>>; MARKERS]> {
        let state = self.timeline.now();
        if !state.init() || self.timeline.timestamp() != timestamp {
            return None;
        }
        let screen = self.screen_in_use(ScreenId::new(state.screen_id))?;
        let near_points = detected_points(&near_points);
        let markers = build_markers_from_points(&near_points, self.near_field(), None);
        let matched = state.match_markers_from_eskf(&markers, &[], &screen.object_points);
        let pose = Isometry3::from_parts(
            state.filter.position.coords.into(),
            state.filter.orientation,
        );
        Some(std::array::from_fn(|marker| {
            let expected = pose.inverse_transform_point(&screen.object_points[marker]);
            let seen = markers[matched.nf[marker]?].position;
            Some(seen.coords - expected.xy().coords / expected.z)
        }))
    }

    /// Solves pose and aimpoint from the current filter state, applying the device's stored
    /// zero offset if it has one.
    async fn raycast(&mut self, device: &Device, context: &DeviceTaskContext) -> RaycastSolution {
        let mut offsets = context.device_offsets.lock().await;
        if let Some(rotation) = self.pending_zero.take()
            && let Some(offset) = offsets.get_mut(&device.uuid)
        {
            info!(
                "Zero for {:02x?} follows the refined calibration: moved {:.4} deg",
                device.uuid,
                offset.rotation.angle_to(&rotation).to_degrees()
            );
            offset.rotation = rotation;
        }
        let offset = offsets.get(&device.uuid).copied();
        drop(offsets);
        let screen_calibrations = context.screen_calibrations.load();
        let followed = self.screen_scope.screens(&screen_calibrations);
        let screen_id = ScreenId::new(self.timeline.now().screen_id);
        if screen_calibrations.get(screen_id).is_none() || !followed.contains(screen_id) {
            return RaycastSolution {
                poses: None,
                aim: None,
                screen_id,
            };
        }
        let (pose, aimpoint_and_distance) =
            ats_helpers::raycast_update(screen_calibrations.for_cv(), self.timeline.now(), offset);

        if pose.is_none() {
            trace!(
                "raycast_update returned None pose for device {:02x?}. Screen calibrations count: {}, screen_id: {}",
                device.uuid,
                screen_calibrations.iter().len(),
                screen_id.get()
            );
        }

        RaycastSolution {
            poses: pose.map(|(rotation, translation)| Poses {
                tracker: transform_pose_for_client(rotation, translation),
                sight: sight_pose(rotation, translation, offset),
            }),
            // Turned away from the screen, the line of sight meets its plane behind the tracker.
            aim: aimpoint_and_distance
                .filter(|(_, distance)| distance.is_finite() && *distance > 0.0)
                .map(|(point, distance)| Aim {
                    aimpoint: point.coords,
                    distance,
                }),
            screen_id,
        }
    }

    /// Without an aim there is no event.
    fn publish_solution(
        &self,
        device: &Device,
        solution: RaycastSolution,
        context: &DeviceTaskContext,
    ) {
        let (Some(poses), Some(aim)) = (solution.poses, solution.aim) else {
            trace!(
                "No aim for device {:02x?}, skipping tracking event",
                device.uuid
            );
            return;
        };
        trace!(
            "Sending TrackingEvent for device {:02x?}: aimpoint=({:.3}, {:.3}), distance={:.3}",
            device.uuid, aim.aimpoint.x, aim.aimpoint.y, aim.distance
        );
        context.emit_device_event(
            device,
            DeviceEventKind::TrackingEvent(TrackingEvent {
                timestamp: self.timeline.timestamp(),
                aimpoint: aim.aimpoint,
                pose: poses.tracker,
                aim_pose: poses.sight,
                distance: aim.distance,
                screen_id: solution.screen_id,
            }),
        );
    }
}

/// Refinement of the near-field optics and marker pattern, kept per connection.
///
/// The estimator watches frames the filter is tracking. When it accepts a solution,
/// [`Self::apply_refinement`] puts a refined near-field camera and copy of the screen calibrations
/// next to the configured ones, and later frames are matched with those. The server's list and the
/// unit's settings stay untouched. [`Self::calibrations_for_frame`] decides which list a
/// frame uses and when the refinement is discarded.
///
/// `raycast` keeps using the server's list: it reads the screen geometry, and refinement
/// changes only marker positions.
impl DeviceTracker {
    /// The calibrations to track against: the server's, with this connection's refined marker
    /// positions if an estimate was accepted. A new list from the server drops the refinement,
    /// since the list describes a pattern that has been measured again.
    fn calibrations_for_frame(&mut self, loaded: Arc<Calibrations>) -> Arc<Calibrations> {
        let current = self
            .refinement
            .source
            .as_ref()
            .is_some_and(|source| Arc::ptr_eq(source, &loaded));
        if !current {
            let followed = self.screen_scope.screens(&loaded);
            let scoped = (!loaded.iter().all(|(id, _)| followed.contains(id))).then(|| {
                Arc::new(
                    loaded
                        .iter()
                        .filter(|(id, _)| followed.contains(*id))
                        .map(|(id, screen)| (id, screen.clone()))
                        .collect(),
                )
            });
            self.refinement = NearFieldRefinement {
                source: Some(Arc::clone(&loaded)),
                scoped,
                ..NearFieldRefinement::default()
            };
            self.move_zero_with_optics();
        }
        match &self.refinement.accepted {
            Some(accepted) => Arc::clone(&accepted.calibrations),
            None => self.refinement.scoped.clone().unwrap_or(loaded),
        }
    }

    /// Whether the camera can also see markers of calibrated screens that the tracker doesn't
    /// follow, such as those of another group.
    const fn sees_other_screens(&self) -> bool {
        self.refinement.scoped.is_some()
    }

    /// The calibration of a screen with this connection's refined marker positions, if any. A
    /// screen that isn't followed has the server's.
    fn screen_in_use(
        &self,
        screen_id: ScreenId,
    ) -> Option<&odyssey_common::ScreenCalibration<f32>> {
        let refinement = &self.refinement;
        let refined = refinement.accepted.as_ref().map(|it| &it.calibrations);
        [refined, refinement.source.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|list| list.get(screen_id))
    }

    /// Runs whenever the camera or the marker pattern in use may have changed, also when a
    /// refinement is dropped.
    fn move_zero_with_optics(&mut self) {
        let Some(mut anchor) = self.zero_anchor.take() else {
            return;
        };
        if let Some(screen) = self.screen_in_use(anchor.screen_id) {
            if !anchor.is_on(screen) {
                // The screen was calibrated anew, maybe because its markers moved after the zero
                // was taken. The frame says nothing about them then.
                return;
            }
            if let Some(rotation) = anchor.rezero(self.near_field(), screen) {
                self.pending_zero = Some(rotation);
            }
        }
        self.zero_anchor = Some(anchor);
    }

    /// Gives the estimator for `screen_id` the frame's matched markers, and applies a solution
    /// once it accepts one. `matched` indexes `near_markers` in pattern order.
    fn feed_estimator(
        &mut self,
        screen_id: ScreenId,
        matched: &[Option<usize>; MARKERS],
        near_markers: &[Marker],
        units_per_px: f64,
        calibrations: &Calibrations,
    ) {
        let near_field = self.near_field();
        let (fx, fy) = (near_field.p.m11, near_field.p.m22);
        let (cx, cy) = (near_field.p.m13, near_field.p.m23);
        if self
            .refinement
            .estimator
            .as_ref()
            .is_none_or(|current| current.screen_id != screen_id)
        {
            // Each estimator starts from the stored pattern, so a later solve checks an
            // earlier correction against the file instead of against itself.
            let stored = self.refinement.source.as_deref().unwrap_or(calibrations);
            let Some(calibration) = stored.get(screen_id) else {
                return;
            };
            // The camera model is stated in report units, so the estimator's intrinsics and
            // the observations below are too; `units_per_px` scales its pixel thresholds.
            let base = Intrinsics {
                fx: f64::from(fx),
                fy: f64::from(fy),
                cx: f64::from(cx),
                cy: f64::from(cy),
            };
            let markers = calibration.object_points.map(nalgebra::OPoint::cast);
            self.refinement.estimator = Some(Box::new(ScreenEstimator {
                screen_id,
                estimator: CalibrationEstimator::new(base, markers, units_per_px),
            }));
        }
        let Some(ScreenEstimator { estimator, .. }) = self.refinement.estimator.as_deref_mut()
        else {
            return;
        };
        // The marker positions are normalized by the same projection matrix, so this restores
        // the pixel the unit reported (after undistortion).
        let observations = matched.map(|index| {
            index.map(|i| {
                let n = near_markers[i].position;
                Vector2::new(f64::from(fx * n.x + cx), f64::from(fy * n.y + cy))
            })
        });
        let filter = &self.timeline.at_frame().filter;
        let pose = Isometry3::from_parts(
            Translation3::from(filter.position.coords.cast::<f64>()),
            filter.orientation.cast::<f64>(),
        );
        estimator.observe(&pose, observations);
        if !estimator.ready() {
            return;
        }
        if let Some(refinement) = estimator.solve() {
            self.apply_refinement(screen_id, &refinement, calibrations);
        }
    }

    /// In memory only: the unit's stored settings and the server's calibrations stay as they
    /// were, so a reconnect starts from the configured values again.
    fn apply_refinement(
        &mut self,
        screen_id: ScreenId,
        refinement: &Refinement,
        calibrations: &Calibrations,
    ) {
        self.refinement.estimator = None;
        let Some(near_field) = refined_near_field(self.near_field(), &refinement.intrinsics) else {
            return;
        };
        let mut refined = calibrations.clone();
        if let Some(calibration) = refined.get_mut(screen_id) {
            calibration.object_points = refinement.markers.map(nalgebra::OPoint::cast);
        }
        self.note_moved_markers(screen_id, refinement);
        info!(
            "Refined near-field optics for screen {}: focal x{:.4} (sd {:.4}), held-out RMS {:.2} -> {:.2}",
            screen_id.get(),
            refinement.intrinsics.fx / f64::from(self.near_field().p.m11),
            refinement.focal_sd,
            refinement.rms_before,
            refinement.rms_after
        );
        self.refinement.accepted = Some(AcceptedRefinement {
            near_field,
            calibrations: Arc::new(refined),
        });
        self.move_zero_with_optics();
    }

    /// Records the markers an accepted solve found moved. A marker is queued for saving, with
    /// every other confirmed marker, when the solve and the previous one that flagged it both
    /// pin it to [`SAVE_MAX_SD_M`], the two shifts are consistent within [`SAVE_CHI2_99`], the
    /// later solve saw at least [`SAVE_NEW_VIEW_SHARE`] of its frames from directions the earlier
    /// one never did, and the shift stays within [`SAVE_MAX_SHIFT_M`]. A solve that passes the
    /// shift cap and the sd limit becomes the sighting the next solve is checked against.
    fn note_moved_markers(&mut self, screen_id: ScreenId, refinement: &Refinement) {
        let Some(stored) = self
            .refinement
            .source
            .as_deref()
            .and_then(|list| list.get(screen_id))
        else {
            return;
        };
        let mut confirmed = Vec::new();
        for &marker in &refinement.moved_markers {
            let shift = (refinement.markers[marker].coords
                - stored.object_points[marker].coords.cast::<f64>())
            .xy();
            let covariance = refinement.marker_covariance[marker];
            if shift.norm() > SAVE_MAX_SHIFT_M {
                self.refinement.sightings[marker] = None;
                continue;
            }
            // A NaN covariance is not determined, so compare in the passing direction.
            let determined = covariance.symmetric_eigenvalues().max() < SAVE_MAX_SD_M.powi(2);
            if !determined {
                continue;
            }
            let directions = &refinement.view_directions;
            let sighting = Sighting {
                shift,
                covariance,
                views: directions.iter().map(view_bin).collect(),
            };
            let independent = |earlier: &Sighting| {
                let new_views = directions
                    .iter()
                    .filter(|d| !earlier.views.contains(&view_bin(d)))
                    .count();
                !directions.is_empty()
                    && new_views as f64 >= SAVE_NEW_VIEW_SHARE * directions.len() as f64
            };
            let consistent = |earlier: &Sighting| {
                let gap = shift - earlier.shift;
                (earlier.covariance + covariance)
                    .try_inverse()
                    .is_some_and(|inverse| (gap.transpose() * inverse * gap)[0] <= SAVE_CHI2_99)
            };
            let earlier = self.refinement.sightings[marker].replace(sighting);
            if earlier.is_some_and(|earlier| independent(&earlier) && consistent(&earlier)) {
                confirmed.push(MovedMarker {
                    marker,
                    shift_m: [shift.x as f32, shift.y as f32],
                });
            }
        }
        if confirmed.is_empty() {
            return;
        }
        let mut corrected = stored.clone();
        for moved in &confirmed {
            corrected.object_points[moved.marker] = refinement.markers[moved.marker].cast();
        }
        self.refinement.pending_save = Some((
            corrected,
            Correction::of_moved_markers(screen_id, stored.clone(), confirmed),
        ));
    }
}

impl SeenFrame {
    /// The pose this frame alone gives.
    fn solve(
        &self,
        camera: &RosOpenCvIntrinsics<f32>,
        screen: &odyssey_common::ScreenCalibration<f32>,
    ) -> Option<Isometry3<f32>> {
        let markers = build_markers_from_points(&self.near_points, camera, None);
        odyssey_cv::foveated::do_pnp(
            MarkerMatching {
                nf: self.matched,
                wf: [None; MARKERS],
            },
            &markers,
            &[],
            self.gravity,
            &screen.object_points,
        )
    }
}

impl ZeroAnchor {
    /// Whether `screen` is the calibration the zero was taken on, apart from corrected markers.
    fn is_on(&self, screen: &odyssey_common::ScreenCalibration<f32>) -> bool {
        let uncorrected = odyssey_common::ScreenCalibration {
            object_points: self.screen.object_points,
            ..screen.clone()
        };
        uncorrected == self.screen
    }

    /// The zero rotation that keeps the zero point on target with this camera and pattern. `None`
    /// when it is right already or the frame can't be solved with them.
    fn rezero(
        &mut self,
        camera: &RosOpenCvIntrinsics<f32>,
        screen: &odyssey_common::ScreenCalibration<f32>,
    ) -> Option<UnitQuaternion<f32>> {
        if *camera == self.camera && *screen == self.screen {
            return None;
        }
        let pose = self.frame.solve(camera, screen)? * self.solved.inverse() * self.pose;
        let rotation = zero_rotation_for_pose(&pose, screen, self.translation, self.target)?;
        self.camera = camera.clone();
        self.screen = screen.clone();
        Some(rotation)
    }
}

/// Whether `correction` is for the calibration that is saved now. The hub takes a second or two to
/// notice that Odyssey Desktop has saved another one, so the file counts too.
fn corrects_current(dir: &Path, screens: &Calibrations, correction: &Correction) -> bool {
    let previous = Some(&correction.previous);
    screens.get(correction.screen_id) == previous
        && load_calibration(dir, correction.screen_id).ok().as_ref() == previous
}

/// Gravity direction in the frame the marker pipeline expects (y and z swapped).
fn gravity_in_sensor_frame(orientation: &Rotation3<f32>) -> UnitVector3<f32> {
    let global_down = Vector3::z_axis().into_inner();
    let local = orientation.inverse_transform_vector(&global_down);
    UnitVector3::new_normalize(Vector3::new(local.x, local.z, local.y))
}

/// Pixel coordinates of the markers the sensor actually saw. An all-zero point is an empty slot.
fn detected_points(points: &[Point2<u16>]) -> Vec<Point2<f32>> {
    points
        .iter()
        .filter(|p| p.x != 0 || p.y != 0)
        .map(|p| Point2::new(f32::from(p.x), f32::from(p.y)))
        .collect()
}

/// The client's coordinate convention flips y and z relative to the vision pipeline's.
/// The flip is its own inverse, so it both converts to and recovers from client space.
fn client_axis_flip() -> Matrix3<f32> {
    Matrix3::new(1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, -1.0)
}

fn transform_pose_for_client(rotmat: Matrix3<f32>, transvec: Vector3<f32>) -> Pose {
    let flip = client_axis_flip();
    let rotation = flip * rotmat * flip;
    let translation = flip * Matrix3x1::new(transvec.x, transvec.y, transvec.z);
    Pose {
        rotation,
        translation,
    }
}

/// The line the aimpoint is measured along, from a tracker pose in the vision pipeline's
/// convention. A unit without a zero aims along its own forward axis.
fn sight_pose(
    rotation: Matrix3<f32>,
    translation: Vector3<f32>,
    offset: Option<Isometry3<f32>>,
) -> Pose {
    let offset = offset.unwrap_or_else(Isometry3::identity);
    transform_pose_for_client(
        rotation * offset.rotation.to_rotation_matrix().matrix(),
        rotation * offset.translation.vector + translation,
    )
}

/// The filter's pose behind a client-side `TrackingEvent`. The event's pose has been through
/// `transform_pose_for_client`, so the flip is undone.
fn tracker_pose(event: &TrackingEvent) -> Isometry3<f32> {
    let flip = client_axis_flip();
    let rotation = Rotation3::from_matrix_unchecked(flip * event.pose.rotation * flip);
    Isometry3::from_parts(
        (flip * event.pose.translation).into(),
        UnitQuaternion::from_rotation_matrix(&rotation),
    )
}

/// Zero offset quaternion from a client-side `TrackingEvent`.
pub(super) fn calculate_zero_offset_from_tracking_event(
    zero_translation: Translation3<f32>,
    zero_target_in_screen_space: Point2<f32>,
    screen_calibrations: &Calibrations,
    te: &TrackingEvent,
) -> Option<UnitQuaternion<f32>> {
    let screen_calibration = screen_calibrations.get(te.screen_id)?;
    zero_rotation_for_pose(
        &tracker_pose(te),
        screen_calibration,
        zero_translation,
        zero_target_in_screen_space,
    )
}

/// The rotation that turns the unit's forward axis, from `translation` on a unit at `pose`,
/// toward `target` on the screen.
fn zero_rotation_for_pose(
    pose: &Isometry3<f32>,
    calibration: &odyssey_common::ScreenCalibration<f32>,
    translation: Translation3<f32>,
    target: Point2<f32>,
) -> Option<UnitQuaternion<f32>> {
    let target_3d = calibration.point_at_uv(target)?;
    let zero_position = pose * Point3::from(translation.vector);
    let desired_direction = pose.rotation.inverse_transform_vector(&{
        let v = target_3d - zero_position;
        let norm = v.norm();
        if norm.abs() < f32::EPSILON {
            return None;
        }
        v / norm
    });
    UnitQuaternion::rotation_between(&Vector3::z(), &desired_direction)
}

fn build_markers_from_points(
    raw_points: &[Point2<f32>],
    camera_model: &RosOpenCvIntrinsics<f32>,
    stereo_iso: Option<&Isometry3<f32>>,
) -> Vec<Marker> {
    if raw_points.is_empty() {
        return Vec::new();
    }
    let undistorted = undistort_points(camera_model, raw_points);
    let intrinsics = ros_opencv_intrinsics_type_convert(camera_model);
    undistorted
        .into_iter()
        .map(|pt| {
            let normalized = to_normalized_image_coordinates(pt, &intrinsics, stereo_iso);
            Marker {
                position: Point2::new(normalized.x, normalized.y),
            }
        })
        .collect()
}

/// Report coordinates of the markers the filter matched, in pattern order.
fn matched_report_points(
    matched: &[Option<usize>; MARKERS],
    raw_points: &[Point2<f32>],
) -> ArrayVec<[u16; 2], MARKERS> {
    matched
        .iter()
        .flatten()
        .filter_map(|&index| raw_points.get(index))
        .map(|p| [p.x.round() as u16, p.y.round() as u16])
        .collect()
}

/// `current` with the focal length and principal point of `refined`. The pipeline normalizes
/// by `P` after undistorting with `K`, so only `K` changes the result; both move together
/// (`K` by the shift in its own pixel scale) to stay consistent.
fn refined_near_field(
    current: &RosOpenCvIntrinsics<f32>,
    refined: &Intrinsics,
) -> Option<RosOpenCvIntrinsics<f32>> {
    let scale_x = (refined.fx / f64::from(current.p.m11)) as f32;
    let scale_y = (refined.fy / f64::from(current.p.m22)) as f32;
    let shift_x = (refined.cx - f64::from(current.p.m13)) as f32;
    let shift_y = (refined.cy - f64::from(current.p.m23)) as f32;
    let (mut p, mut k) = (current.p, current.k);
    k.m13 += shift_x * current.k.m11 / current.p.m11;
    k.m23 += shift_y * current.k.m22 / current.p.m22;
    p.m13 += shift_x;
    p.m23 += shift_y;
    p.m11 *= scale_x;
    p.m22 *= scale_y;
    k.m11 *= scale_x;
    k.m22 *= scale_y;
    RosOpenCvIntrinsics::from_components(p, k, current.distortion.clone(), current.rect).ok()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use odyssey_autocalib::session::save_calibration;
    use odyssey_hub_common::device::{
        DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
    };
    use odyssey_hub_common::events::{DeviceEvent, Event};
    use odyssey_hub_common::firmware_version::FirmwareVersion;
    use odyssey_protocol::{ImpactReport, ImuReport};
    use tokio::sync::broadcast;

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
        let only =
            |ids: &[u8]| ScreenScope::Screens(ids.iter().copied().map(ScreenId::new).collect());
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
            assert!(
                (aim_pose.translation - pose.translation - pose.rotation * start).norm() < 1e-5
            );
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
            let fitted = calculate_zero_offset_from_tracking_event(
                zero.translation,
                target,
                &screens,
                &event,
            )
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
        let matched =
            tracker.observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &calibrations);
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
            let reason =
                unmatched::reason(&markers[1..], level, still, calibrations, other_screens);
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
                tracker.apply_refinement(
                    SCREEN,
                    &refinement_moving_marker_4(&stored, solve),
                    &stored,
                );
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
        let ways: [(&str, DropRefinement); 4] = [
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
            auto_transport: false,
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

    #[test]
    fn hints_wait_for_an_initialized_filter() {
        let calibrations = edge_calibrations();
        let seen = seen_from_front(&calibrations);
        let (tx, mut rx) = mpsc::channel(8);
        let mut tracker = lite1_tracker();
        tracker.set_hint_sink(tx.downgrade());

        // Three of the six points cannot start the filter, so nothing is matched or sent.
        let matched = tracker.observe_with(
            0,
            &seen[..3],
            &[],
            MarkersReport::UNITS_PER_PX,
            &calibrations,
        );
        assert!(!tracker.timeline.now().init());
        assert!(matched.is_empty());
        assert!(!tracker.hints.send(Instant::now(), &matched, 0));
        rx.try_recv().unwrap_err();

        let matched =
            tracker.observe_with(0, &seen, &[], MarkersReport::UNITS_PER_PX, &calibrations);
        assert!(tracker.hints.send(Instant::now(), &matched, 0));
        assert!(matches!(
            rx.try_recv(),
            Ok(DeviceTaskMessage::MarkerHint(_))
        ));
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
}
