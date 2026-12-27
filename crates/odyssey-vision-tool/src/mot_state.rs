//! The tracking results the views draw: each camera's markers, the foveated aimpoint and pose, and
//! the aim of the last frame, which impacts are matched with.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_2;

use arrayvec::ArrayVec;
use nalgebra::{Isometry3, Matrix3, Matrix3x1, Point2, Rotation3, Vector3};
use odyssey_cv::foveated::FoveatedAimpointState;
use odyssey_cv::timeline::{Sample, Timeline};
use odyssey_protocol::ImuReport;

use crate::TestFrame;
use crate::mot_runner::Frame;

/// Without motion for this long, tracking starts over.
const MAX_GAP_US: u32 = 100_000;

/// Madgwick filter gain (beta).
const MADGWICK_BETA: f32 = 0.2;

#[derive(Debug)]
pub struct MotState {
    // Normalized to 0.0..=1.0.
    pub fv_aimpoint: Point2<f32>,

    pub distance: f32,

    pub nf_markers2: ArrayVec<Marker, 16>,
    pub wf_markers2: ArrayVec<Marker, 16>,

    /// Set when the markers came from a legacy `CombinedMarkersReport`
    /// (4095x4095) rather than a `MarkersReport` (PAG7665QN, 320x240 with 6
    /// fractional bits, so at most 20416x15296).
    pub legacy_markers: bool,

    pub orientation: Rotation3<f32>,
    pub madgwick: ahrs::Madgwick<f32>,

    pub rotation_mat: Matrix3<f32>,
    pub translation_mat: Matrix3x1<f32>,

    /// The tracking filter, corrected by each frame at the time it was taken.
    pub timeline: Timeline,
    /// Frames from after the latest motion report.
    pub(crate) waiting: VecDeque<Frame>,
    /// The time that the latest motion report covers. `None` before the first one.
    motion_interval_us: Option<u32>,
    pub fv_zero_offset: Isometry3<f32>,

    /// The aim when the last frame was in, which is what an impact counts for.
    pub(crate) last_frame_aim: TestFrame,
}

impl Default for MotState {
    fn default() -> Self {
        Self {
            fv_aimpoint: Point2::new(0.0, 0.0),
            distance: 0.0,
            legacy_markers: true,
            orientation: Rotation3::identity(),
            // Each motion report sets the sample period.
            madgwick: ahrs::Madgwick::new(1. / 100., MADGWICK_BETA),
            rotation_mat: Matrix3::identity(),
            translation_mat: Matrix3x1::default(),
            nf_markers2: ArrayVec::default(),
            wf_markers2: ArrayVec::default(),
            timeline: Timeline::new(FoveatedAimpointState::new(), 0),
            waiting: VecDeque::new(),
            motion_interval_us: None,
            fv_zero_offset: Isometry3::identity(),
            last_frame_aim: TestFrame::default(),
        }
    }
}

impl MotState {
    /// Prepares for new report streams, whose clock can differ from that of the last ones.
    pub(crate) fn start_streams(&mut self) {
        self.waiting.clear();
        self.motion_interval_us = None;
    }

    /// Moves the filter through the `samples` of one motion report, whose mean is `mean`.
    pub(crate) fn predict(&mut self, mean: &ImuReport, samples: &[ImuReport]) {
        let start = mean.timestamp.wrapping_sub(mean.duration_us);
        if self.motion_interval_us.is_none() {
            self.timeline = Timeline::new(self.timeline.now().clone(), start);
        } else if start.wrapping_sub(self.timeline.timestamp()) > MAX_GAP_US {
            // Also when the clock went back.
            tracing::warn!("Motion is missing; restarting tracking");
            self.timeline = Timeline::new(FoveatedAimpointState::new(), start);
            self.waiting.clear();
        }
        self.motion_interval_us = Some(mean.duration_us);
        // The first sample also covers a short gap before it.
        let samples = samples.iter().map(|sample| Sample {
            timestamp: sample.timestamp,
            accel: -sample.accel.xzy(),
            gyro: -sample.gyro.xzy(),
        });
        self.timeline.predict(samples.collect());
    }

    /// The time at which a frame taken at `taken_at` corrects the filter, or `None` while its
    /// motion is still on the way.
    pub(crate) fn frame_time(&self, taken_at: u32) -> Option<u32> {
        let latest = self.timeline.timestamp();
        let Some(interval) = self.motion_interval_us else {
            return Some(latest);
        };
        if self.timeline.covers(taken_at) {
            return Some(taken_at);
        }
        // Frames take longer to get here than motion does. So this motion is late or lost.
        (taken_at.wrapping_sub(latest) >= interval).then_some(latest)
    }

    /// How far the unit is rolled about its aiming axis, in radians. Zero is upright, at any
    /// pitch.
    pub(crate) fn cant(&self) -> f32 {
        let gravity = self.orientation.inverse_transform_vector(&Vector3::z());
        f32::atan2(-gravity.z, -gravity.x) + FRAC_PI_2
    }

    /// Where the tracker aims now, as a datapoint.
    pub(crate) fn aim(&self) -> TestFrame {
        TestFrame {
            fv_aimpoint_x: self.fv_aimpoint.x,
            fv_aimpoint_y: self.fv_aimpoint.y,
            opposite_cant: self.cant().to_degrees(),
            position_x: self.translation_mat.x,
            position_y: self.translation_mat.y,
            position_z: self.translation_mat.z,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub mot_id: u8,
    pub normalized: Point2<f32>,
}

impl Marker {
    pub fn odyssey_cv_marker(&self) -> odyssey_cv::foveated::Marker {
        odyssey_cv::foveated::Marker {
            position: self.normalized.cast(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datapoints_record_the_roll_at_any_pitch() {
        let mut state = MotState::default();
        for pitch in [-30.0_f32, 0.0, 5.0] {
            for roll in [-10.0_f32, 0.0, 10.0] {
                state.orientation =
                    Rotation3::from_axis_angle(&Vector3::x_axis(), pitch.to_radians())
                        * Rotation3::from_axis_angle(&Vector3::y_axis(), roll.to_radians());
                let cant = state.aim().opposite_cant;
                assert!(
                    (cant - roll).abs() < 0.01,
                    "pitch {pitch}, roll {roll}: {cant}"
                );
            }
        }
    }
}
