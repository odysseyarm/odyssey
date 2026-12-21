//! Tracking from a unit's report streams: [`MotRunner`] holds the state shared with the UI,
//! and [`run`] feeds it marker, IMU and impact reports for one acquisition session.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use ahrs::Ahrs as _;
use arrayvec::ArrayVec;
use eros::{Context as _, Result, bail};
use nalgebra::{Isometry3, Matrix3, Point2, Rotation3, Translation3, UnitVector3, Vector3};
use odyssey_cv::{calculate_rotational_offset, to_normalized_image_coordinates};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::UnitMsg;
use odyssey_protocol::{ImuReport, MarkersReport, SpotsReport};
use odyssey_usb::device::{GeneralSettings, MarkerReport, VmDevice};
use opencv_ros_camera::RosOpenCvIntrinsics;
use parking_lot::Mutex;
use tokio_stream::StreamExt as _;

use crate::{Marker, TestFrame};

/// Most markers either sensor reports in one frame.
const MAX_MARKERS: usize = 16;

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
    pub screen_calibrations: ArrayVec<
        (u8, odyssey_common::ScreenCalibration<f32>),
        { (odyssey_common::MAX_SCREEN_ID + 1) as usize },
    >,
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
    let result = tokio::select! {
        result = markers_loop(&runner, &device) => result,
        result = imu_stream(&runner, &device) => result,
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
    let fv_state = &mut runner.state.fv_state;
    let offset = runner.state.fv_zero_offset;
    let (pose, aimpoint_and_d) =
        odyssey_cv::helpers::raycast_update(screen_calibrations, fv_state, Some(offset));
    if let Some(pose) = pose {
        let flip_yz = Matrix3::from_diagonal(&Vector3::new(1., -1., -1.));

        let rot = Rotation3::from_matrix_unchecked(flip_yz * pose.0 * flip_yz);
        let trans = Translation3::from(flip_yz * pose.1);
        runner.state.rotation_mat = *rot.matrix();
        runner.state.translation_mat = trans.vector;
    }
    if let Some(aimpoint_and_d) = aimpoint_and_d {
        runner.state.fv_aimpoint = aimpoint_and_d.0;
        runner.state.distance = aimpoint_and_d.1;
    }
}

/// One camera's detected points, after dropping empty slots, undistorting
/// and normalizing them.
struct ProcessedPoints {
    /// `(mot_id, pixel position)` of every point that was detected.
    tuples: ArrayVec<(u8, Point2<f32>), MAX_MARKERS>,
    normalized: ArrayVec<Point2<f32>, MAX_MARKERS>,
    markers: ArrayVec<Marker, MAX_MARKERS>,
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
        .map(|(&(mot_id, _), &normalized)| Marker {
            mot_id,
            pattern_id: None,
            normalized,
        })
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
    let q = calculate_rotational_offset(&wf_ordered, &nf_ordered);
    runner.general_config.stereo_iso.rotation *= q.cast();
    runner.wfnf_realign = false;
}

async fn markers_loop(runner: &Mutex<MotRunner>, device: &VmDevice) -> Result<()> {
    let mut markers_stream = device
        .stream_marker_reports()
        .await
        .context("failed to start markers stream")?;

    loop {
        let report = markers_stream
            .next()
            .await
            .context("markers stream ended")?;
        let (legacy, nf_points, wf_points) = match report {
            MarkerReport::Current(report) => (false, report.points, Default::default()),
            MarkerReport::Legacy(report) => (true, report.nf_points, report.wf_points),
        };

        let mut runner = runner.lock();

        runner.state.legacy_markers = legacy;

        let nf = process_points(&nf_points, &runner.general_config.camera_model_nf, None);
        let wf = process_points(
            &wf_points,
            &runner.general_config.camera_model_wf,
            Some(&runner.general_config.stereo_iso.cast()),
        );

        runner.state.nf_markers2 = nf.markers;
        runner.state.wf_markers2 = wf.markers;

        let gravity_vec = UnitVector3::new_unchecked(
            runner
                .state
                .orientation
                .inverse_transform_vector(&Vector3::z_axis())
                .xzy(),
        );

        if runner.wfnf_realign {
            realign_stereo_rotation(&mut runner, &wf.normalized, &nf.normalized, gravity_vec);
        }

        let nf_markers_cv = runner
            .state
            .nf_markers2
            .iter()
            .map(Marker::odyssey_cv_marker)
            .collect::<ArrayVec<_, MAX_MARKERS>>();
        let wf_markers_cv = runner
            .state
            .wf_markers2
            .iter()
            .map(Marker::odyssey_cv_marker)
            .collect::<ArrayVec<_, MAX_MARKERS>>();
        let screen_calibrations = runner.screen_calibrations.clone();
        runner.state.fv_state.observe_markers(
            &nf_markers_cv,
            &wf_markers_cv,
            gravity_vec.cast(),
            &screen_calibrations,
        );

        update_raycast(&mut runner);

        // Nothing matches WF markers into the `*_markers` / `wf_reproj` lists,
        // so every point stays unmatched and those lists stay empty. The
        // canvases still read them.
        runner.state.nf_points = nf.tuples;
        runner.state.wf_points = wf.tuples;
        runner.state.nf_markers.clear();
        runner.state.wf_markers.clear();
        runner.state.wf_reproj.clear();

        let gravity_angle = -gravity_vec.z.atan2(-gravity_vec.x).to_degrees() + 90.0;
        runner.state.push_aimpoint(gravity_angle);

        if runner.record_packets {
            let report = if legacy {
                UnitMsg::LegacyCombinedMarkersReport(CombinedMarkersReport {
                    nf_points,
                    wf_points,
                })
            } else {
                UnitMsg::MarkersReport(MarkersReport { points: nf_points })
            };
            runner.push_recorded_packet(report)?;
        }
    }
}

fn create_point_tuples(points: &[Point2<u16>]) -> ArrayVec<(u8, Point2<f32>), MAX_MARKERS> {
    points
        .iter()
        .enumerate()
        .filter(|(_id, pos)| **pos != Point2::new(0, 0))
        .map(|(id, pos)| (id as u8, Point2::new(f32::from(pos.x), f32::from(pos.y))))
        .collect()
}

async fn imu_stream(runner: &Mutex<MotRunner>, device: &VmDevice) -> Result<()> {
    let mut imu_stream = device
        .stream_imu()
        .await
        .context("failed to start IMU stream")?;
    while let Some(raw) = imu_stream.next().await {
        let mut runner = runner.lock();
        // Keep the raw report: playback applies the saved calibration itself.
        if runner.record_packets {
            runner.push_recorded_packet(UnitMsg::ImuReport(raw))?;
        }

        // Bias and scale correction from the device's stored IMU config.
        let imu = ImuReport {
            accel: raw.corrected_accel(&runner.general_config.accel_config.into()),
            gyro: raw.corrected_gyro(&runner.general_config.gyro_config.into()),
            timestamp: raw.timestamp,
            duration_us: raw.duration_us,
        };
        let period = Duration::from_micros(u64::from(imu.duration_us));

        if period.is_zero() {
            continue;
        }
        runner
            .state
            .fv_state
            .predict(-imu.accel.xzy(), -imu.gyro.xzy(), period);
        *runner.state.madgwick.sample_period_mut() = period.as_secs_f32();

        let _ = runner
            .state
            .madgwick
            .update_imu(&Vector3::from(imu.gyro), &Vector3::from(imu.accel));
        runner.state.orientation = runner.state.madgwick.quat.to_rotation_matrix();

        odyssey_cv::series_add!(imu_data, (-imu.accel.xzy().cast(), -imu.gyro.xzy().cast()));

        update_raycast(&mut runner);
    }
    bail!("IMU stream ended")
}

async fn impact_loop(runner: &Mutex<MotRunner>, device: &VmDevice) -> Result<()> {
    let mut impact_stream = device
        .stream_impact()
        .await
        .context("failed to start impact stream")?;
    while let Some(impact) = impact_stream.next().await {
        let runner = runner.lock();
        if runner.record_impact {
            let (aimpoint, cant, position) = runner.state.latest_aimpoint();
            runner.datapoints.lock().push(TestFrame {
                fv_aimpoint_x: Some(aimpoint.x),
                fv_aimpoint_y: Some(aimpoint.y),
                opposite_cant: Some(cant),
                position_x: Some(position.x),
                position_y: Some(position.y),
                position_z: Some(position.z),
            });
        }
        if runner.record_packets {
            runner.push_recorded_packet(UnitMsg::ImpactReport(impact))?;
        }
    }
    bail!("impact stream ended")
}
