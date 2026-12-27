//! Tracking from a unit's report streams: [`MotRunner`] holds the state shared with the UI,
//! and [`run`] feeds it marker, IMU and impact reports for one acquisition session.

use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use ahrs::Ahrs as _;
use arrayvec::ArrayVec;
use eros::{Context as _, Result, bail};
use nalgebra::{Isometry3, Matrix3, Point2, Rotation3, Translation3, UnitVector3, Vector3};
use odyssey_cv::{
    calculate_rotational_offset, helpers as ats_helpers, to_normalized_image_coordinates,
};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::v1::{Capabilities, UnitMsg};
use odyssey_protocol::{ImpactReport, ImuReport, MarkersReport, SpotsReport};
use odyssey_usb::device::{GeneralSettings, MarkerReport, MotionReport, VmDevice};
use opencv_ros_camera::RosOpenCvIntrinsics;
use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use tokio_stream::StreamExt as _;

use crate::{Marker, TestFrame};

/// Most markers either sensor reports in one frame.
const MAX_MARKERS: usize = 16;

/// Fewer matched markers than a pose solve needs are not worth steering exposure by.
const MIN_HINT_POINTS: usize = 4;
/// The tracker needs a hint fresher than its own 300 ms expiry, and each hint costs a packet.
const HINT_INTERVAL: Duration = Duration::from_millis(100);
/// A hint older than this describes markers that may have moved, so it is not repeated.
const HINT_FRESH: Duration = Duration::from_millis(300);
const HINT_TIMEOUT: Duration = Duration::from_millis(500);
const MARKER_HINT_MAX: usize = odyssey_protocol::marker_hint::MAX_POINTS;

/// When the filter last matched enough markers, and the hint it produced.
type MarkerHintState = Option<(Instant, MarkerHint)>;

/// Screens with a calibration, with room for every [`odyssey_common::MAX_SCREEN_ID`].
pub type ScreenCalibrations = ArrayVec<
    (u8, odyssey_common::ScreenCalibration<f32>),
    { (odyssey_common::MAX_SCREEN_ID + 1) as usize },
>;

/// The tracking state shared between the UI and the device-stream tasks.
///
/// Lock order is the runner first, then `packets` or `datapoints`.
pub struct MotRunner {
    pub state: crate::MotState,
    pub device: Option<VmDevice>,
    pub general_config: GeneralSettings,
    pub record_impact: bool,
    pub record_packets: bool,
    pub datapoints: Arc<Mutex<Vec<TestFrame>>>,
    pub packets: Arc<Mutex<Vec<(u128, UnitMsg)>>>,
    pub wfnf_realign: bool,
    pub spots_report: Option<SpotsReport>,
    pub screen_calibrations: ScreenCalibrations,
}

impl std::fmt::Debug for MotRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MotRunner")
            .field("record_impact", &self.record_impact)
            .field("record_packets", &self.record_packets)
            .field("wfnf_realign", &self.wfnf_realign)
            .finish_non_exhaustive()
    }
}

impl MotRunner {
    /// Nothing is connected or recorded yet.
    pub(crate) fn new(screen_calibrations: ScreenCalibrations) -> Self {
        Self {
            state: crate::MotState::default(),
            device: None,
            general_config: GeneralSettings::default(),
            record_impact: false,
            record_packets: false,
            datapoints: Arc::default(),
            packets: Arc::default(),
            wfnf_realign: true,
            spots_report: None,
            screen_calibrations,
        }
    }

    /// Uses the settings that the tracker has now. They hold its stored camera rotation, which has
    /// to be realigned again.
    pub(crate) fn set_config(&mut self, config: GeneralSettings) {
        self.general_config = config;
        self.wfnf_realign = true;
    }

    /// Runs once the settings of a tracker that connected are in use. Its zero, tilt, pose and aim
    /// stay only for the same tracker.
    pub(crate) fn on_tracker_connected(&mut self, same_as_before: bool) {
        if !same_as_before {
            self.state = crate::MotState::default();
        }
    }

    /// Appends `report` to the recording, stamped with the current time.
    fn push_recorded_packet(&self, report: UnitMsg) -> Result<()> {
        let timestamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("cannot record packets before the Unix epoch")?
            .as_millis();
        self.packets.lock().push((timestamp, report));
        Ok(())
    }
}

/// Starts one acquisition session for the currently selected device.
///
/// Ending any stream ends the session and drops the other subscriptions. The
/// caller owns cancellation and must await it before starting a replacement.
///
/// # Errors
///
/// Returns an error when no device is selected or any subscribed device stream
/// fails.
pub async fn run(runner: Arc<Mutex<MotRunner>>) -> Result<()> {
    let device = runner.lock().device.clone().context("no device selected")?;
    runner.lock().spots_report = None;
    runner.lock().state.start_streams();
    let (hints, hint_rx) = watch::channel(None);
    let result = tokio::select! {
        result = markers_loop(&runner, &device, &hints) => result,
        result = hint_loop(hint_rx, &device) => result,
        result = imu_stream(&runner, &device, &hints) => result,
        result = impact_loop(&runner, &device) => result,
        result = spots_loop(&runner, &device) => result,
    };
    runner.lock().spots_report = None;
    result
}

async fn spots_loop(runner: &Mutex<MotRunner>, device: &VmDevice) -> Result<()> {
    let mut stream = match device.stream_spots().await {
        Ok(stream) => stream,
        Err(error) => {
            tracing::debug!(%error, "spots stream unsupported");
            std::future::pending().await
        }
    };

    loop {
        let report = stream.next().await.context("spots stream ended")?;
        let mut runner = runner.lock();
        if runner.record_packets {
            runner.spots_report = Some(report.clone());
            runner.push_recorded_packet(UnitMsg::SpotsReport(report))?;
        } else {
            runner.spots_report = Some(report);
        }
    }
}

fn update_raycast(runner: &mut MotRunner) {
    let screen_calibrations = &runner.screen_calibrations;
    let filter = runner.state.timeline.now();
    let offset = runner.state.fv_zero_offset;
    let (pose, aimpoint_and_d) =
        odyssey_cv::helpers::raycast_update(screen_calibrations, filter, Some(offset));
    if let Some(pose) = pose {
        let flip_yz = Matrix3::from_diagonal(&Vector3::new(1., -1., -1.));

        let rot = Rotation3::from_matrix_unchecked(flip_yz * pose.0 * flip_yz);
        let trans = Translation3::from(flip_yz * pose.1);
        runner.state.rotation_mat = *rot.matrix();
        runner.state.translation_mat = trans.vector;
    }
    // Turned away from the screen, the line of sight meets its plane behind the tracker. As in the
    // hub, that is no aim, and the last one stays.
    if let Some((aimpoint, distance)) = aimpoint_and_d
        && distance.is_finite()
        && distance > 0.0
    {
        runner.state.fv_aimpoint = aimpoint;
        runner.state.distance = distance;
    }
}

/// One camera's detected points, after dropping empty slots, undistorting
/// and normalizing them.
#[derive(Debug)]
struct ProcessedPoints {
    /// `(mot_id, pixel position)` of every point that was detected.
    tuples: ArrayVec<(u8, Point2<f32>), MAX_MARKERS>,
    normalized: ArrayVec<Point2<f32>, MAX_MARKERS>,
    markers: ArrayVec<Marker, MAX_MARKERS>,
}

/// One marker report.
#[derive(Debug)]
pub(crate) struct Frame {
    /// The middle of the exposure, on the clock of the motion reports.
    taken_at: u32,
    legacy: bool,
    near: ProcessedPoints,
    wide: ProcessedPoints,
}

/// Applies the camera model to a camera's raw points.
fn process_points(
    points: &[Point2<u16>],
    camera_model: &RosOpenCvIntrinsics<f32>,
    stereo_iso: Option<&Isometry3<f32>>,
) -> ProcessedPoints {
    let tuples = create_point_tuples(points);
    let points_raw: ArrayVec<_, MAX_MARKERS> = tuples.iter().map(|&(_, p)| p).collect();
    let intrinsics = odyssey_common::ros_opencv_intrinsics_type_convert(camera_model);
    let points_transformed = odyssey_cv::undistort_points(&intrinsics, &points_raw);
    let normalized: ArrayVec<_, MAX_MARKERS> = points_transformed
        .iter()
        .map(|&p| to_normalized_image_coordinates(p, &intrinsics, stereo_iso))
        .collect();
    let markers = tuples
        .iter()
        .zip(&normalized)
        .map(|(&(mot_id, _), &normalized)| Marker { mot_id, normalized })
        .collect();
    ProcessedPoints {
        tuples,
        normalized,
        markers,
    }
}

/// Re-derives the rotation between the wide- and near-field cameras from a
/// frame in which both see the same markers.
fn realign_stereo_rotation(
    runner: &mut MotRunner,
    wf_normalized: &[Point2<f32>],
    nf_normalized: &[Point2<f32>],
    gravity_vec: UnitVector3<f32>,
) {
    let Some((wf_match_ix, _, _)) = odyssey_cv::foveated::identify_markers(
        wf_normalized,
        gravity_vec.cast(),
        &runner.screen_calibrations,
    ) else {
        return;
    };
    let wf_match = wf_match_ix.map(|i| wf_normalized[i].coords);
    let (nf_match_ix, _) = odyssey_cv::foveated::match3(nf_normalized, &wf_match);
    if !nf_match_ix.iter().all(Option::is_some) {
        return;
    }
    let nf_ordered = nf_match_ix.map(|i| {
        let i = i.expect("every nf marker matched: checked above");
        nf_normalized[i].coords.push(1.0)
    });
    let wf_ordered = wf_match_ix.map(|i| wf_normalized[i].coords.push(1.0));
    // The stored rotation has already been applied to the wide-field points, so what is left of
    // the misalignment goes on top of it.
    let q = calculate_rotational_offset(&wf_ordered, &nf_ordered);
    let rotation = &mut runner.general_config.stereo_iso.rotation;
    *rotation = q.cast() * *rotation;
    runner.wfnf_realign = false;
}

/// Report coordinates of the markers the tracking filter matched to the pattern. Empty until the
/// filter has a pose.
fn matched_report_points(
    runner: &MotRunner,
    near_markers: &[odyssey_cv::foveated::Marker],
    raw_points: &[(u8, Point2<f32>)],
) -> ArrayVec<[u16; 2], MARKER_HINT_MAX> {
    let filter = runner.state.timeline.at_frame();
    if !filter.init() {
        return ArrayVec::new();
    }
    let Some(calibration) =
        ats_helpers::get_screen_calibration(&runner.screen_calibrations, filter.screen_id)
    else {
        return ArrayVec::new();
    };
    filter
        .match_markers_from_eskf(near_markers, &[], &calibration.object_points)
        .nf
        .iter()
        .flatten()
        .filter_map(|&index| raw_points.get(index))
        .map(|(_, p)| [p.x.round() as u16, p.y.round() as u16])
        .collect()
}

/// Repeats the latest hint to the tracker, so its exposure loop meters the matched markers
/// instead of guessing which spots are markers. A failed send is logged and retried on the next
/// tick, as the hub does.
async fn hint_loop(hints: watch::Receiver<MarkerHintState>, device: &VmDevice) -> Result<()> {
    if !device
        .hello()
        .capabilities
        .contains(Capabilities::MARKER_HINT)
    {
        return std::future::pending().await;
    }
    let mut tick = tokio::time::interval(HINT_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let Some((at, hint)) = *hints.borrow() else {
            continue;
        };
        if at.elapsed() >= HINT_FRESH {
            continue;
        }
        match tokio::time::timeout(HINT_TIMEOUT, device.send_marker_hint(hint)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "failed to send marker hint"),
            Err(_elapsed) => tracing::warn!("sending a marker hint timed out"),
        }
    }
}

async fn markers_loop(
    runner: &Mutex<MotRunner>,
    device: &VmDevice,
    hints: &watch::Sender<MarkerHintState>,
) -> Result<()> {
    let mut markers_stream = device
        .stream_marker_reports()
        .await
        .context("failed to start markers stream")?;

    loop {
        let report = markers_stream
            .next()
            .await
            .context("markers stream ended")?;
        let (legacy, timestamp, nf_points, wf_points) = match report {
            MarkerReport::Current(report) => {
                (false, report.timestamp, report.points, Default::default())
            }
            MarkerReport::Legacy(report) => {
                (true, report.timestamp, report.nf_points, report.wf_points)
            }
        };

        let mut runner = runner.lock();
        if runner.record_packets {
            let report = if legacy {
                UnitMsg::LegacyCombinedMarkersReport(CombinedMarkersReport {
                    timestamp,
                    nf_points,
                    wf_points,
                })
            } else {
                UnitMsg::MarkersReport(MarkersReport {
                    timestamp,
                    points: nf_points,
                })
            };
            runner.push_recorded_packet(report)?;
        }

        let frame = Frame {
            taken_at: timestamp,
            legacy,
            near: process_points(&nf_points, &runner.general_config.camera_model_nf, None),
            wide: process_points(
                &wf_points,
                &runner.general_config.camera_model_wf,
                Some(&runner.general_config.stereo_iso.cast()),
            ),
        };
        runner.state.waiting.push_back(frame);
        observe_waiting(&mut runner, hints);
    }
}

/// Corrects the filter with the frames whose motion is known.
fn observe_waiting(runner: &mut MotRunner, hints: &watch::Sender<MarkerHintState>) {
    while let Some(taken_at) = runner.state.waiting.front().map(|frame| frame.taken_at)
        && let Some(time) = runner.state.frame_time(taken_at)
        && let Some(frame) = runner.state.waiting.pop_front()
    {
        hints.send_replace(observe_frame(runner, frame, time));
    }
}

/// Corrects the filter with `frame` as taken at `time`. Returns the hint for the tracker.
fn observe_frame(runner: &mut MotRunner, frame: Frame, time: u32) -> MarkerHintState {
    let Frame {
        legacy, near, wide, ..
    } = frame;
    let down = runner
        .state
        .orientation
        .inverse_transform_vector(&Vector3::z_axis())
        .xzy();
    let gravity = runner
        .state
        .timeline
        .gravity_at(time, UnitVector3::new_unchecked(down));
    if runner.wfnf_realign {
        realign_stereo_rotation(runner, &wide.normalized, &near.normalized, gravity);
    }

    let cv_markers = |markers: &[Marker]| {
        markers
            .iter()
            .map(Marker::odyssey_cv_marker)
            .collect::<ArrayVec<_, MAX_MARKERS>>()
    };
    let near_markers = cv_markers(&near.markers);
    let observed = runner.state.timeline.observe_markers(
        time,
        &near_markers,
        &cv_markers(&wide.markers),
        gravity,
        &runner.screen_calibrations,
    );
    let matched = if legacy || observed.is_none() {
        ArrayVec::new()
    } else {
        matched_report_points(runner, &near_markers, &near.tuples)
    };
    let filter = runner.state.timeline.at_frame();
    let brightness = ats_helpers::get_screen_calibration(
        &runner.screen_calibrations,
        filter.screen_id,
    )
    .map_or(0, |calibration| {
        odyssey_protocol::marker_hint::brightness_units(
            calibration.marker_brightness(&filter.filter.position.coords),
        )
    });

    update_raycast(runner);

    runner.state.legacy_markers = legacy;
    runner.state.nf_markers2 = near.markers;
    runner.state.wf_markers2 = wide.markers;
    runner.state.last_frame_aim = runner.state.aim();

    (matched.len() >= MIN_HINT_POINTS)
        .then(|| (Instant::now(), MarkerHint::new(&matched, brightness)))
}

fn create_point_tuples(points: &[Point2<u16>]) -> ArrayVec<(u8, Point2<f32>), MAX_MARKERS> {
    points
        .iter()
        .enumerate()
        .filter(|(_id, pos)| **pos != Point2::new(0, 0))
        .map(|(id, pos)| (id as u8, Point2::new(f32::from(pos.x), f32::from(pos.y))))
        .collect()
}

/// The mean motion over `samples`, summed as the hub sums it. `None` if they cover no time.
fn mean_of_samples(samples: &[ImuReport]) -> Option<ImuReport> {
    let first = samples.first()?;
    let start = first.timestamp.wrapping_sub(first.duration_us);
    let mut interval = odyssey_cv::imu::Integrator::starting_at(start);
    for sample in samples {
        interval.push(sample.timestamp, sample.accel, sample.gyro);
    }
    let motion = interval.finish()?;
    Some(ImuReport {
        timestamp: samples.last()?.timestamp,
        accel: motion.accel,
        gyro: motion.gyro,
        duration_us: motion.duration_us,
    })
}

async fn imu_stream(
    runner: &Mutex<MotRunner>,
    device: &VmDevice,
    hints: &watch::Sender<MarkerHintState>,
) -> Result<()> {
    let mut imu_stream = device
        .stream_motion()
        .await
        .context("failed to start IMU stream")?;
    while let Some(motion) = imu_stream.next().await {
        let mut runner = runner.lock();
        // Keep the raw report: playback applies the saved calibration itself.
        if runner.record_packets {
            runner.push_recorded_packet(match motion.clone() {
                MotionReport::Mean(report) => UnitMsg::ImuReport(report),
                MotionReport::Samples(batch) => UnitMsg::ImuBatch(batch),
            })?;
        }
        on_motion(&mut runner, motion.into_reports(), hints);
    }
    bail!("IMU stream ended")
}

/// Moves the filter through the `samples` of one motion report.
fn on_motion(
    runner: &mut MotRunner,
    mut samples: Vec<ImuReport>,
    hints: &watch::Sender<MarkerHintState>,
) {
    // Bias and scale correction from the device's stored IMU config.
    let accel_config = runner.general_config.accel_config.into();
    let gyro_config = runner.general_config.gyro_config.into();
    for sample in &mut samples {
        sample.accel = sample.corrected_accel(&accel_config);
        sample.gyro = sample.corrected_gyro(&gyro_config);
    }
    let Some(mean) = mean_of_samples(&samples) else {
        return;
    };
    let state = &mut runner.state;
    state.predict(&mean, &samples);
    let period = Duration::from_micros(u64::from(mean.duration_us));
    *state.madgwick.sample_period_mut() = period.as_secs_f32();
    let _ = state.madgwick.update_imu(&mean.gyro, &mean.accel);
    state.orientation = state.madgwick.quat.to_rotation_matrix();

    odyssey_cv::series_add!(
        imu_data,
        (-mean.accel.xzy().cast(), -mean.gyro.xzy().cast())
    );

    observe_waiting(runner, hints);
    update_raycast(runner);
}

async fn impact_loop(runner: &Mutex<MotRunner>, device: &VmDevice) -> Result<()> {
    let mut impact_stream = device
        .stream_impact()
        .await
        .context("failed to start impact stream")?;
    while let Some(impact) = impact_stream.next().await {
        on_impact(&runner.lock(), impact)?;
    }
    bail!("impact stream ended")
}

fn on_impact(runner: &MotRunner, impact: ImpactReport) -> Result<()> {
    if runner.record_impact {
        runner.datapoints.lock().push(runner.state.last_frame_aim);
    }
    if runner.record_packets {
        runner.push_recorded_packet(UnitMsg::ImpactReport(impact))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use nalgebra::{Point3, UnitQuaternion};
    use odyssey_common::{MarkerPower, ScreenCalibration};

    use super::*;

    fn runner(screen: ScreenCalibration<f32>) -> MotRunner {
        MotRunner::new([(0, screen)].into_iter().collect())
    }

    const WIDTH: f32 = 1.6;
    const HEIGHT: f32 = 0.9;
    const DISTANCE: f32 = 2.5;

    fn screen() -> ScreenCalibration<f32> {
        ScreenCalibration {
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::from_diagonal(&Vector3::new(1.0 / WIDTH, 1.0 / HEIGHT, 1.0)),
            object_points: [
                (0.1, 1.0),
                (0.1, 0.0),
                (0.9, 0.0),
                (0.5, 1.0),
                (0.9, 1.0),
                (0.5, 0.0),
            ]
            .map(|(x, y)| Point3::new(x * WIDTH, y * HEIGHT, 0.0)),
            marker_power: MarkerPower::default(),
            surface: None,
        }
    }

    /// The markers as seen from in front of the middle of the screen.
    fn rays() -> [Vector3<f32>; 6] {
        let camera = Point3::new(WIDTH / 2.0, HEIGHT / 2.0, -DISTANCE);
        screen().object_points.map(|p| p - camera)
    }

    fn project(v: Vector3<f32>) -> Point2<f32> {
        Point2::from(v.xy() / v.z)
    }

    /// A hand that sweeps 10° to each side twice a second: up to 126 °/s.
    fn yaw(micros: u32) -> f32 {
        10_f32.to_radians() * (4.0 * std::f32::consts::PI * micros as f32 * 1e-6).sin()
    }

    fn swept_frame(micros: u32) -> Frame {
        let turn = Rotation3::from_axis_angle(&Vector3::y_axis(), yaw(micros));
        let normalized: ArrayVec<_, MAX_MARKERS> = rays()
            .iter()
            .map(|ray| project(turn.inverse() * ray))
            .collect();
        let points = |normalized: ArrayVec<Point2<f32>, MAX_MARKERS>| ProcessedPoints {
            tuples: (0..).zip(normalized.iter().copied()).collect(),
            markers: (0..)
                .zip(&normalized)
                .map(|(mot_id, &normalized)| Marker { mot_id, normalized })
                .collect(),
            normalized,
        };
        Frame {
            taken_at: micros,
            legacy: false,
            near: points(normalized),
            wide: points(ArrayVec::new()),
        }
    }

    fn swept_motion(end: u32) -> Vec<ImuReport> {
        (end - 10_000..end)
            .step_by(1_000)
            .map(|start| ImuReport {
                timestamp: start + 1_000,
                duration_us: 1_000,
                accel: Vector3::z() * 9.81,
                gyro: -Vector3::z() * ((yaw(start + 1_000) - yaw(start)) / 1e-3),
            })
            .collect()
    }

    #[test]
    fn the_aim_keeps_up_when_frames_arrive_before_or_after_their_motion() {
        for late in [1_000, 12_000, 40_000] {
            let mut runner = runner(screen());
            let (hints, _) = watch::channel(None);
            let mut worst = 0_f32;
            for now in (1_000..1_400_000).step_by(1_000) {
                if now > late && (now - late) % 6_000 == 0 {
                    runner.state.waiting.push_back(swept_frame(now - late));
                    observe_waiting(&mut runner, &hints);
                }
                if now % 10_000 == 0 {
                    on_motion(&mut runner, swept_motion(now), &hints);
                    if now > 500_000 {
                        let hit = (runner.state.fv_aimpoint.x - 0.5) * WIDTH;
                        worst = worst.max((hit - DISTANCE * yaw(now).tan()).abs());
                    }
                }
            }
            assert!(worst < 3e-3, "{worst} m with frames {late} us late");
            assert!(hints.borrow().is_some());
        }
    }

    #[test]
    fn an_impact_counts_for_the_aim_of_the_last_frame() {
        let mut runner = runner(screen());
        runner.record_impact = true;
        let (hints, _) = watch::channel(None);
        observe_frame(&mut runner, swept_frame(0), 0);
        let aimed = runner.state.aim();
        assert_ne!(aimed, TestFrame::default());
        // Motion after the frame moves the aim that the window shows.
        for end in (10_000..=100_000).step_by(10_000) {
            on_motion(&mut runner, swept_motion(end), &hints);
        }
        assert_ne!(runner.state.aim(), aimed);
        on_impact(&runner, ImpactReport { timestamp: 100_000 }).unwrap();
        assert_eq!(*runner.datapoints.lock(), [aimed]);
    }

    #[test]
    fn a_frame_waits_for_its_motion_but_not_for_lost_motion() {
        let mut state = crate::MotState::default();
        assert_eq!(state.frame_time(5_000), Some(0), "no motion to wait for");
        let predict = |state: &mut crate::MotState, end| {
            let samples = swept_motion(end);
            state.predict(&mean_of_samples(&samples).unwrap(), &samples);
        };
        predict(&mut state, 20_000);
        assert_eq!(state.frame_time(15_000), Some(15_000));
        assert_eq!(state.frame_time(29_999), None, "its motion is on the way");
        assert_eq!(state.frame_time(30_000), Some(20_000), "it is overdue");
        // One lost report is bridged. The clock of a tracker that restarted is picked up.
        predict(&mut state, 40_000);
        assert_eq!(state.timeline.timestamp(), 40_000);
        predict(&mut state, 10_000);
        assert_eq!(state.timeline.timestamp(), 10_000);
    }

    #[test]
    fn realigned_cameras_agree_on_the_markers() {
        let near = rays();

        // The wide-field camera is mounted sideways and sits 2 degrees off its calibration.
        let stored = Rotation3::from_axis_angle(&Vector3::z_axis(), 90_f32.to_radians());
        let error = Rotation3::from_axis_angle(&Vector3::x_axis(), 2_f32.to_radians());
        let actual = error * stored;

        let mut runner = runner(screen());
        runner.general_config.stereo_iso.rotation = stored.into();
        // `process_points` hands over wide-field points turned by the stored rotation.
        let wide = near.map(|v| project(stored * (actual.inverse() * v)));
        realign_stereo_rotation(&mut runner, &wide, &near.map(project), Vector3::y_axis());

        assert!(!runner.wfnf_realign);
        let left = runner
            .general_config
            .stereo_iso
            .rotation
            .angle_to(&actual.into())
            .to_degrees();
        assert!(left < 0.05, "still {left} degrees off");
    }
}
