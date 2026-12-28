//! Measures how late a unit stamps its frames, and how its motion sensor is turned against its
//! camera, from a recording.
//!
//! The motion sensor says where the markers should be in the next frame. That is most right when
//! the frame has the time it was taken at and the motion is turned to the camera's axes. So this
//! replays the recording through the hub's tracker with other frame times and turns, and looks for
//! the smallest distance between the markers and where the filter expects them.

use std::collections::BTreeMap;

use nalgebra::{Point2, Rotation3, SMatrix, SVector, Vector2, Vector3};
use serde::Serialize;

use super::{Error, Input, Sample, Trace, drive, require};

/// The search ends this far from the times in the recording, in microseconds. The datasheets put
/// the delay of an ATS Lite1 well inside.
const MAX_DELAY_US: f64 = 6_000.0;
/// The search ends at this turn about each axis, in degrees. A chip soldered askew is off by less.
const MAX_ANGLE_DEG: f64 = 5.0;
/// Limits in the order of [`Parameters`].
const LIMITS: [f64; PARAMETERS] = [MAX_DELAY_US, MAX_ANGLE_DEG, MAX_ANGLE_DEG, MAX_ANGLE_DEG];
/// How much a parameter changes to see what it does.
const STEPS: [f64; PARAMETERS] = [300.0, 0.3, 0.3, 0.3];
/// Changes smaller than this end the search.
const SETTLED: [f64; PARAMETERS] = [5.0, 0.005, 0.005, 0.005];
const MAX_ROUNDS: usize = 10;

/// A measurement less sure than this is no use: the delay in microseconds, an angle in degrees.
const MAX_DELAY_SD_US: f64 = 300.0;
const MAX_ANGLE_SD_DEG: f64 = 0.3;

/// The filter needs this long to find the sensors' biases.
const SETTLE_US: u32 = 1_000_000;
/// The recording is cut into this many pieces, to see how much the result depends on each.
const PIECES: usize = 8;

const PARAMETERS: usize = 4;
/// How late the frames are stamped, in microseconds. Then the turn from the motion sensor to the
/// camera, about the camera's axes to the right, down and forward, in degrees.
type Parameters = SVector<f64, PARAMETERS>;
type Information = SMatrix<f64, PARAMETERS, PARAMETERS>;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Estimate {
    pub value: f64,
    /// One standard deviation.
    pub sd: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Measurement {
    /// How much later than they were taken the frames are stamped. Add it to the delay that the
    /// firmware of the recording assumed.
    pub frames_late_ms: Estimate,
    /// The turn from the motion sensor to the camera, about the camera's axes to the right, down
    /// and forward.
    pub imu_to_camera_deg: [Estimate; 3],
    /// RMS distance between the markers and where the filter expected them, in milliradians: as
    /// recorded, and with the values above.
    pub marker_error_mrad: [f64; 2],
    /// Markers behind the result.
    pub markers: usize,
    /// Why not to use the result. Empty for a good measurement.
    pub problems: Vec<String>,
}

/// The distance of each marker from where the filter expected it, by its frame's time since the
/// first one and its place in the pattern.
type MarkerErrors = BTreeMap<(u32, usize), Vector2<f64>>;

/// Finds the frame delay and the turn that fit `trace` best.
///
/// # Errors
/// Returns an error for an invalid trace, or one that isn't the recording of one unit whose frames
/// have a time, or if tracking never starts.
pub async fn measure(trace: &Trace) -> Result<Measurement, Error> {
    trace.validate()?;
    let recording = Recording::new(trace)?;

    // From too far off, the closest minimum can be the wrong one.
    let mut best = (f64::INFINITY, Parameters::zeros());
    for delay_ms in [-6.0, -4.0, -2.0, 0.0, 2.0, 4.0, 6.0] {
        let parameters = Parameters::new(delay_ms * 1e3, 0.0, 0.0, 0.0);
        let error = rms(recording.replay(&parameters).await?.values());
        if error < best.0 {
            best = (error, parameters);
        }
    }

    let mut parameters = best.1;
    let mut fit = Fit::around(&recording, &parameters).await?;
    let mut settled = false;
    for _ in 0..MAX_ROUNDS {
        let next = Parameters::from_fn(|i, _| {
            (parameters[i] + fit.change[i]).clamp(-LIMITS[i], LIMITS[i])
        });
        settled = (0..PARAMETERS).all(|i| (next[i] - parameters[i]).abs() < SETTLED[i]);
        parameters = next;
        if settled {
            break;
        }
        fit = Fit::around(&recording, &parameters).await?;
    }

    let mut problems = Vec::new();
    if fit.sd[0] > MAX_DELAY_SD_US || fit.sd.iter().skip(1).any(|sd| *sd > MAX_ANGLE_SD_DEG) {
        problems.push(
            "Too little motion. Record again, and swing and turn the tracker about all its axes while it sees the markers."
                .into(),
        );
    } else if (0..PARAMETERS).any(|i| parameters[i].abs() >= LIMITS[i]) {
        problems.push(format!(
            "The best value is at the edge of the search, {} ms or {MAX_ANGLE_DEG} degrees, so the real one can be beyond it.",
            MAX_DELAY_US * 1e-3,
        ));
    } else if !settled {
        problems.push("The search did not settle on a value.".into());
    }
    let as_recorded = recording.replay(&Parameters::zeros()).await?;
    let corrected = recording.replay(&parameters).await?;
    let estimate = |i: usize, scale: f64| Estimate {
        value: parameters[i] * scale,
        sd: fit.sd[i] * scale,
    };
    Ok(Measurement {
        frames_late_ms: estimate(0, 1e-3),
        imu_to_camera_deg: [1, 2, 3].map(|i| estimate(i, 1.0)),
        marker_error_mrad: [&as_recorded, &corrected].map(|errors| 1e3 * rms(errors.values())),
        markers: corrected.len(),
        problems,
    })
}

fn rms<'a>(errors: impl ExactSizeIterator<Item = &'a Vector2<f64>>) -> f64 {
    let count = errors.len() as f64;
    (errors.map(Vector2::norm_squared).sum::<f64>() / count).sqrt()
}

/// The next step of the search, from how the marker errors change with each parameter.
struct Fit {
    change: Parameters,
    sd: Parameters,
}

impl Fit {
    async fn around(recording: &Recording<'_>, parameters: &Parameters) -> Result<Self, Error> {
        let base = recording.replay(parameters).await?;
        let mut moved = Vec::with_capacity(PARAMETERS);
        for (i, step) in STEPS.into_iter().enumerate() {
            let mut parameters = *parameters;
            parameters[i] += step;
            moved.push(recording.replay(&parameters).await?);
        }
        // A reflection or a wrong match is far off. It counts by its direction only.
        let mut sizes: Vec<f64> = base.values().map(Vector2::norm).collect();
        sizes.sort_by(f64::total_cmp);
        let usual = sizes[sizes.len() / 2];

        let mut pieces = [(Information::zeros(), Parameters::zeros()); PIECES];
        let (mut squares, mut weights) = (0.0, 0.0);
        for (index, (marker, error)) in base.iter().enumerate() {
            let Some(slopes) = moved
                .iter()
                .zip(STEPS)
                .map(|(moved, step)| Some((moved.get(marker)? - error) / step))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let slopes = SMatrix::<f64, 2, PARAMETERS>::from_columns(&slopes);
            let weight = (3.0 * usual / error.norm()).min(1.0);
            let (information, pull) = &mut pieces[index * PIECES / base.len()];
            *information += slopes.transpose() * slopes * weight;
            *pull -= slopes.transpose() * error * weight;
            squares += weight * error.norm_squared();
            weights += 2.0 * weight;
        }
        // Without motion, any value fits. Then this keeps it, within the limits.
        let variance = squares / weights;
        let limits = Parameters::from(LIMITS);
        let prior = Information::from_diagonal(&limits.map(|limit| variance / limit.powi(2)));
        let solve = |without: Option<usize>| {
            let kept = pieces
                .iter()
                .enumerate()
                .filter(|(i, _)| Some(*i) != without);
            let (information, pull) = kept.fold((prior, Parameters::zeros()), |sum, (_, piece)| {
                (sum.0 + piece.0, sum.1 + piece.1)
            });
            information
                .try_inverse()
                .map(|inverse| (inverse * pull, inverse))
                .ok_or_else(|| Error::Invalid("the marker errors have no smallest value".into()))
        };
        let (change, inverse) = solve(None)?;
        // The errors of one second look alike, so their number says little. How much the result
        // changes without a piece of the recording says more.
        let mut jackknife = Parameters::zeros();
        for piece in 0..PIECES {
            jackknife += (solve(Some(piece))?.0 - change).map(|change| change.powi(2));
        }
        let share = (PIECES - 1) as f64 / PIECES as f64;
        let sd = jackknife.zip_map(&inverse.diagonal(), |spread, noise| {
            (share * spread).max(variance * noise).sqrt()
        });
        Ok(Self { change, sd })
    }
}

/// A motion report with its times on a clock that doesn't wrap.
struct MotionReport {
    start: i64,
    end: i64,
    accel: Vector3<f32>,
    gyro: Vector3<f32>,
}

/// The reports of one unit, on the clock of its motion sensor.
struct Recording<'a> {
    trace: &'a Trace,
    motion: Vec<MotionReport>,
    frames: Vec<(i64, &'a Input)>,
}

impl<'a> Recording<'a> {
    fn new(trace: &'a Trace) -> Result<Self, Error> {
        require(
            trace.sources.len() == 1,
            "the recording must be of one unit",
        )?;
        let mut motion = Vec::new();
        let mut frames = Vec::new();
        let mut latest = None;
        let mut unwrap = |timestamp: u32| {
            let latest = latest.get_or_insert(i64::from(timestamp));
            *latest += i64::from(timestamp.wrapping_sub(*latest as u32) as i32);
            *latest
        };
        for sample in &trace.samples {
            match &sample.input {
                Input::Imu {
                    timestamp,
                    duration_us,
                    accel,
                    gyro,
                } => {
                    let end = unwrap(*timestamp);
                    motion.push(MotionReport {
                        start: end - i64::from(*duration_us),
                        end,
                        accel: Vector3::from(*accel),
                        gyro: Vector3::from(*gyro),
                    });
                }
                Input::Markers {
                    timestamp: Some(timestamp),
                    ..
                }
                | Input::Combined {
                    timestamp: Some(timestamp),
                    ..
                } => frames.push((unwrap(*timestamp), &sample.input)),
                Input::Markers { .. } | Input::Combined { .. } => {
                    return Err(Error::Invalid("a frame has no time".into()));
                }
                Input::Reset => return Err(Error::Invalid("a recording has no resets".into())),
            }
        }
        Ok(Self {
            trace,
            motion,
            frames,
        })
    }

    /// The marker errors of the hub's tracker with other frame times and turned motion.
    async fn replay(&self, parameters: &Parameters) -> Result<MarkerErrors, Error> {
        let late = parameters[0].round() as i64;
        let first = self.frames.first().map_or(0, |(taken, _)| *taken);
        let mut errors = MarkerErrors::new();
        drive(&self.changed(late, parameters), |tracker, input| {
            let (Input::Markers {
                timestamp: Some(timestamp),
                points,
            }
            | Input::Combined {
                timestamp: Some(timestamp),
                nf_points: points,
                ..
            }) = input
            else {
                return;
            };
            let frame = timestamp.wrapping_sub((first - late) as u32);
            let Some(seen) = tracker
                .marker_errors(*timestamp, points.map(Point2::from))
                .filter(|_| frame >= SETTLE_US)
            else {
                return;
            };
            for (marker, error) in seen.into_iter().enumerate() {
                if let Some(error) = error {
                    errors.insert((frame, marker), error.cast());
                }
            }
        })
        .await?;
        require(!errors.is_empty(), "tracking never started")?;
        Ok(errors)
    }

    /// The trace with every frame `late` microseconds earlier and the motion turned to the
    /// camera's axes. Motion reports are cut at each frame, so that the filter has moved right up to
    /// the frame when it comes.
    fn changed(&self, late: i64, parameters: &Parameters) -> Trace {
        let turn = parameters.fixed_rows::<3>(1).map(f64::to_radians);
        let turn = Rotation3::from_scaled_axis(turn).cast::<f32>();
        // The filter's axes are the wire's with a minus, in the order x, z, y.
        let turned = |wire: &Vector3<f32>| -(turn * -wire.xzy()).xzy();
        let source_id = &self.trace.sources[0].id;
        let begin = self.motion.first().map_or(0, |report| report.start);
        let mut frames = self
            .frames
            .iter()
            .map(|(taken, input)| (taken - late, *input))
            .skip_while(|(taken, _)| *taken <= begin)
            .peekable();
        let mut samples = Vec::with_capacity(self.motion.len() + 2 * self.frames.len());
        let mut push = |at: i64, input: Input| {
            samples.push(Sample {
                elapsed_us: at.abs_diff(begin),
                source_id: source_id.clone(),
                input,
                truth: None,
                expectation: None,
                score: true,
                image_artifacts: Vec::new(),
            });
        };
        for report in &self.motion {
            let (accel, gyro) = (turned(&report.accel).into(), turned(&report.gyro).into());
            let mut start = report.start;
            let mut motion_to = |end: i64| {
                let since = std::mem::replace(&mut start, end);
                Input::Imu {
                    timestamp: end as u32,
                    duration_us: (end - since) as u32,
                    accel,
                    gyro,
                }
            };
            while let Some((taken, input)) = frames.next_if(|(taken, _)| *taken <= report.end) {
                if taken > report.start {
                    push(taken, motion_to(taken));
                }
                let mut input = input.clone();
                if let Input::Markers { timestamp, .. } | Input::Combined { timestamp, .. } =
                    &mut input
                {
                    *timestamp = Some(taken as u32);
                }
                push(taken, input);
            }
            push(report.end, motion_to(report.end));
        }
        Trace {
            samples,
            scene: None,
            ..self.trace.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::{Isometry3, UnitQuaternion};
    use odyssey_usb::device::GeneralSettings;
    use opencv_ros_camera::RosOpenCvIntrinsics;

    use super::super::scenarios::{self, PAG_CENTROID_NOISE, PAG_FOCAL, PAG_GRID, Perturbation};
    use super::*;

    const UNIT_AT: Vector3<f64> = Vector3::new(0.6, 0.34, -2.5);

    /// Where the tracker is and how it is turned, `t` seconds into a recording of calm swings.
    fn swing(t: f64) -> Isometry3<f64> {
        let wave = |hertz: f64, size: f64| size * (std::f64::consts::TAU * hertz * t).sin();
        let at = UNIT_AT + Vector3::new(wave(0.31, 0.1), wave(0.43, 0.05), wave(0.23, 0.1));
        let turn = UnitQuaternion::from_euler_angles(wave(0.7, 0.05), wave(0.5, 0.15), 0.0)
            * UnitQuaternion::from_euler_angles(0.0, 0.0, wave(0.6, 0.1));
        Isometry3::from_parts(at.into(), turn)
    }

    /// What a tracker with an ATS Lite1's camera records for `seconds` along `pose`. Its frames are
    /// stamped `late_us` late, and its motion sensor is turned by `turn` degrees.
    fn record(
        seconds: u32,
        late_us: i64,
        turn: [f64; 3],
        pose: fn(f64) -> Isometry3<f64>,
    ) -> Trace {
        // Importing a recording makes one report of each batch, which is up to this long.
        const REPORT_US: i64 = 15_000;
        const FRAME_US: i64 = 8_333;
        let mut trace = scenarios::builtin_scenarios().remove(0);
        let markers = trace.screens[0].calibration.object_points;
        let center = PAG_GRID.map(|size| f64::from(size) / 2.0);
        let [focal, cx, cy] = [PAG_FOCAL, center[0], center[1]].map(|v| v as f32);
        trace.scene = None;
        trace.sources[0].settings = GeneralSettings {
            camera_model_nf: RosOpenCvIntrinsics::from_params(focal, 0.0, focal, cx, cy),
            ..GeneralSettings::default()
        };
        let camera_from_imu = Rotation3::from_scaled_axis(Vector3::from(turn).map(f64::to_radians));
        let mut noise = Perturbation(7);
        let mut noisy = |value: Vector3<f64>, bias: f64, size: f64| {
            // The wire has the filter's axes with a minus, in the order x, z, y.
            let v = camera_from_imu.inverse() * value;
            let v = v.map(|v| (v + bias + size * noise.next()) as f32);
            [-v.x, -v.z, -v.y]
        };
        // The clock wraps two seconds in.
        let clock = |at: i64| (at - 2_000_000) as u32;
        let end = i64::from(seconds) * 1_000_000;
        let mut inputs = Vec::new();
        for start in (0..end).step_by(REPORT_US as usize) {
            let dt = REPORT_US as f64 * 1e-6;
            let [before, now, after] =
                [0.0, 0.5, 1.0].map(|part| pose((start as f64 * 1e-6) + part * dt));
            let moved =
                before.translation.vector + after.translation.vector - 2.0 * now.translation.vector;
            let push = moved / (dt / 2.0).powi(2) - Vector3::new(0.0, 9.81, 0.0);
            let rate = (before.rotation.inverse() * after.rotation).scaled_axis() / dt;
            inputs.push((
                start + REPORT_US,
                Input::Imu {
                    timestamp: clock(start + REPORT_US),
                    duration_us: REPORT_US as u32,
                    accel: noisy(now.rotation.inverse() * push, 0.05, 0.03),
                    gyro: noisy(rate, 0.005, 0.002),
                },
            ));
        }
        let mut noise = Perturbation(11);
        for taken in (0..end).step_by(FRAME_US as usize) {
            let camera = pose(taken as f64 * 1e-6);
            let mut points = [[0; 2]; 16];
            for (point, marker) in points.iter_mut().zip(markers) {
                let p = camera.inverse_transform_point(&marker.cast());
                *point = [0, 1].map(|axis| {
                    let at = PAG_FOCAL * p[axis] / p.z + center[axis];
                    (at + PAG_CENTROID_NOISE * noise.next()).round() as u16
                });
            }
            let timestamp = Some(clock(taken + late_us));
            inputs.push((taken + 6_000, Input::Markers { timestamp, points }));
        }
        inputs.sort_by_key(|(at, _)| *at);
        let template = trace.samples.remove(0);
        trace.samples = inputs
            .into_iter()
            .map(|(at, input)| Sample {
                elapsed_us: at as u64,
                input,
                truth: None,
                expectation: None,
                score: true,
                ..template.clone()
            })
            .collect();
        trace
    }

    #[tokio::test]
    async fn a_late_camera_and_a_turned_motion_sensor_are_found() {
        for (late_us, turn) in [(1_400, [0.7, -0.5, 0.5]), (-2_300, [0.0, 0.8, -1.0])] {
            let measured = measure(&record(12, late_us, turn, swing))
                .await
                .expect("measures");
            assert!(measured.problems.is_empty(), "{measured:?}");
            let late = measured.frames_late_ms;
            let off = (late.value - late_us as f64 * 1e-3).abs();
            assert!(off < 0.3 && off < 3.0 * late.sd, "{measured:?}");
            for (angle, turn) in measured.imu_to_camera_deg.iter().zip(turn) {
                let off = (angle.value - turn).abs();
                assert!(off < 0.1 && off < 3.0 * angle.sd, "{measured:?}");
            }
            let [recorded, corrected] = measured.marker_error_mrad;
            assert!(corrected < recorded, "{measured:?}");
        }
    }

    #[tokio::test]
    async fn a_still_recording_has_too_little_motion() {
        let still = |_| Isometry3::from_parts(UNIT_AT.into(), UnitQuaternion::identity());
        let measured = measure(&record(6, 1_400, [0.0; 3], still)).await;
        let problems = measured.expect("measures").problems;
        assert!(problems[0].contains("Too little motion"), "{problems:?}");
    }

    #[tokio::test]
    async fn a_delay_past_the_search_is_at_its_edge() {
        let measured = measure(&record(12, 9_000, [0.0; 3], swing)).await;
        let problems = measured.expect("measures").problems;
        assert!(problems[0].contains("edge of the search"), "{problems:?}");
    }

    #[tokio::test]
    async fn only_the_recording_of_one_unit_can_be_measured() {
        let mut trace = record(1, 0, [0.0; 3], swing);
        let mut other = trace.sources[0].clone();
        other.id = "other".into();
        trace.sources.push(other);
        let error = measure(&trace).await.expect_err("two units");
        assert!(error.to_string().contains("one unit"), "{error}");
    }
}
