//! Per-unit tracking: turns sensor reports into the events clients see.
//!
//! IMU reports drive the ESKF's prediction and re-solve the pose. Marker reports are matched
//! to the screen's marker pattern by the ESKF (`odyssey_cv::foveated`). Two things hang off a
//! match:
//!
//! - Marker hints. The matched positions go back to lite1 firmware (`marker_hints.rs`) so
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
    FoveatedAimpointState, GapNoise, Marker, identify_markers_from_screen_calibration,
};
use odyssey_cv::timeline::{Sample, Timeline};
use odyssey_cv::{helpers as ats_helpers, to_normalized_image_coordinates, undistort_points};
use odyssey_hub_common::config::SavedZero;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{
    BatteryEvent, DeviceEventKind, ImpactEvent, ImuEvent, Pose, TrackingEvent,
};
use odyssey_protocol::MarkersReport;
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_usb::device::GeneralSettings;
use opencv_ros_camera::RosOpenCvIntrinsics;
use tracing::{info, trace};

use super::context::{Calibrations, DeviceTaskContext};
use super::marker_hints::MarkerHints;
use super::sensor_streams::{DeviceStreamEvent, Motion};

mod unmatched;
mod zero_anchor;
use unmatched::UnmatchedFrames;
pub(crate) use zero_anchor::ZeroAnchor;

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

/// How long ago the pose of a zero can be: the longest shot lookback, and the way to an app and
/// back.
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
    hints: MarkerHints,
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

/// How the zero in use was taken, which goes with it when it is replaced and put back.
#[derive(Debug, Default)]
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

impl From<Option<ZeroAnchor>> for ZeroBasis {
    /// For a saved zero.
    fn from(anchor: Option<ZeroAnchor>) -> Self {
        Self {
            anchor,
            pending: None,
        }
    }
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
    /// Dropped after each accepted refinement and replaced when the tracked screen changes.
    estimator: Option<ScreenEstimator>,
    /// What the latest accepted solve found for each marker it flagged as moved, waiting for a
    /// later solve to confirm it.
    sightings: [Option<Sighting>; MARKERS],
    /// A confirmed correction for the async caller to write.
    pending_save: Option<(odyssey_common::ScreenCalibration<f32>, Correction)>,
}

impl NearFieldRefinement {
    /// The calibrations that frames are matched with. `None` before the first frame.
    fn in_use(&self) -> Option<Arc<Calibrations>> {
        let accepted = self.accepted.as_ref().map(|it| &it.calibrations);
        let list = accepted.or(self.scoped.as_ref()).or(self.source.as_ref());
        list.map(Arc::clone)
    }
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
    /// Collects frames until it can solve. `None` while it is away in a [`CalibrationSolve`].
    estimator: Option<Box<CalibrationEstimator>>,
    /// Stands for this value, so that a solve from before it was replaced isn't used.
    owner: Arc<()>,
}

/// The collected frames, ready to be solved.
#[derive(Debug)]
pub(crate) struct CalibrationSolve {
    estimator: Box<CalibrationEstimator>,
    owner: Arc<()>,
}

impl CalibrationSolve {
    pub(crate) fn run(mut self) -> SolvedCalibration {
        SolvedCalibration {
            refinement: self.estimator.solve(),
            estimator: self.estimator,
            owner: self.owner,
        }
    }
}

/// What came out of a [`CalibrationSolve`].
#[derive(Debug)]
pub(crate) struct SolvedCalibration {
    /// `None` if the calibration in use is as good.
    refinement: Option<Refinement>,
    estimator: Box<CalibrationEstimator>,
    owner: Arc<()>,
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
            hints: MarkerHints::default(),
            marker_brightness: 0,
            screen_scope: ScreenScope::Automatic,
            corrected_screen: None,
            seen_frames: VecDeque::new(),
            zero_anchor: None,
            pending_zero: None,
            unmatched: UnmatchedFrames::default(),
        }
    }

    /// The hint to send to the tracker now, if one is due.
    pub(super) fn take_hint(&mut self) -> Option<MarkerHint> {
        self.hints.take()
    }

    /// The solve that is due, if any. Run it away from the reports, because it takes a tenth of a
    /// second, and give what comes out to [`Self::solved`].
    pub(super) fn take_solve(&mut self) -> Option<CalibrationSolve> {
        let screen = self.refinement.estimator.as_mut()?;
        Some(CalibrationSolve {
            estimator: screen.estimator.take_if(|estimator| estimator.ready())?,
            owner: Arc::clone(&screen.owner),
        })
    }

    /// Uses what a solve found, unless the camera, the screen or its calibration has changed since
    /// it was handed out.
    pub(super) fn solved(&mut self, solved: SolvedCalibration) {
        let Some(screen) = &mut self.refinement.estimator else {
            return;
        };
        if !Arc::ptr_eq(&screen.owner, &solved.owner) {
            return;
        }
        let screen_id = screen.screen_id;
        screen.estimator = Some(solved.estimator);
        if let Some(refinement) = solved.refinement
            && let Some(calibrations) = self.refinement.in_use()
        {
            self.apply_refinement(screen_id, &refinement, &calibrations);
        }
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
        let camera = self.near_field().clone();
        let screen = self.screen_in_use(screen_id)?.clone();
        ZeroAnchor::new(frame, pose, translation, target, camera, screen)
    }

    /// The zero as it has to be saved: `offset` with the latest correction that no aim has used yet,
    /// and how it was taken.
    pub(super) fn zero_to_save(&self, offset: Isometry3<f32>) -> SavedZero<ZeroAnchor> {
        SavedZero {
            offset: Isometry3 {
                rotation: self.pending_zero.unwrap_or(offset.rotation),
                ..offset
            },
            taken: self.zero_anchor.clone(),
        }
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
            // Only a tracking filter yields enough matched points. Without a new hint, the
            // firmware's expires on its own.
            self.hints
                .matched(Instant::now(), &matched, self.marker_brightness);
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
        self.refinement.in_use().unwrap_or(loaded)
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

    /// Gives the estimator for `screen_id` the frame's matched markers. `matched` indexes
    /// `near_markers` in pattern order.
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
            let estimator = CalibrationEstimator::new(base, markers, units_per_px);
            self.refinement.estimator = Some(ScreenEstimator {
                screen_id,
                estimator: Some(Box::new(estimator)),
                owner: Arc::default(),
            });
        }
        let screen = self.refinement.estimator.as_mut();
        let Some(estimator) = screen.and_then(|screen| screen.estimator.as_mut()) else {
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
mod tests;
