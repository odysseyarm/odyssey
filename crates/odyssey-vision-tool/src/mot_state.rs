//! The tracking results the views draw: each camera's marker points, the foveated aimpoint and
//! pose, and a short aimpoint history that impacts are matched against.

use std::f32::consts::FRAC_PI_2;

use arrayvec::ArrayVec;
use nalgebra::{Isometry3, Matrix3, Matrix3x1, Point2, Rotation3, Vector3};
use odyssey_cv::foveated::FoveatedAimpointState;

#[derive(Debug)]
pub struct MotState {
    // Normalized to 0.0..=1.0.
    pub fv_aimpoint: Point2<f32>,

    pub distance: f32,

    pub nf_points: ArrayVec<(u8, Point2<f32>), 16>,
    pub wf_points: ArrayVec<(u8, Point2<f32>), 16>,
    pub nf_markers: ArrayVec<Point2<f32>, 16>,
    pub wf_markers: ArrayVec<Point2<f32>, 16>,
    pub wf_reproj: ArrayVec<Point2<f32>, 16>,
    pub nf_markers2: ArrayVec<Marker, 16>,
    pub wf_markers2: ArrayVec<Marker, 16>,

    /// Set when the markers came from a legacy `CombinedMarkersReport`
    /// (4095x4095) rather than a `MarkersReport` (PAG7665QN, 320x240 with 6
    /// fractional bits, so at most 20416x15296).
    pub legacy_markers: bool,

    pub screen_id: u8,
    pub orientation: Rotation3<f32>,
    pub madgwick: ahrs::Madgwick<f32>,

    pub rotation_mat: Matrix3<f32>,
    pub translation_mat: Matrix3x1<f32>,

    pub fv_state: FoveatedAimpointState,
    pub fv_zero_offset: Isometry3<f32>,

    fv_aimpoint_history: [(Point2<f32>, f32, Matrix3x1<f32>); 80],
    fv_aimpoint_history_index: usize,
}

impl Default for MotState {
    fn default() -> Self {
        Self {
            fv_aimpoint: Point2::new(0.0, 0.0),
            distance: 0.0,
            legacy_markers: true,
            screen_id: 0,
            orientation: Rotation3::identity(),
            madgwick: ahrs::Madgwick::new(1. / 100., 0.04),
            rotation_mat: Matrix3::identity(),
            translation_mat: Matrix3x1::default(),
            nf_points: ArrayVec::default(),
            wf_points: ArrayVec::default(),
            nf_markers: ArrayVec::default(),
            wf_markers: ArrayVec::default(),
            wf_reproj: ArrayVec::default(),
            nf_markers2: ArrayVec::default(),
            wf_markers2: ArrayVec::default(),
            fv_state: FoveatedAimpointState::new(),
            fv_zero_offset: Isometry3::identity(),
            fv_aimpoint_history: [(Point2::new(0.0, 0.0), 0., Matrix3x1::new(0.0, 0.0, 0.0)); 80],
            fv_aimpoint_history_index: 0,
        }
    }
}

impl MotState {
    /// How far the unit is rolled about its aiming axis, in radians. Zero is upright, at any
    /// pitch.
    pub(crate) fn cant(&self) -> f32 {
        let gravity = self.orientation.inverse_transform_vector(&Vector3::z());
        f32::atan2(-gravity.z, -gravity.x) + FRAC_PI_2
    }

    pub(crate) fn push_aimpoint(&mut self) {
        self.fv_aimpoint_history[self.fv_aimpoint_history_index] = (
            self.fv_aimpoint,
            self.cant().to_degrees(),
            self.translation_mat,
        );
        self.fv_aimpoint_history_index =
            (self.fv_aimpoint_history_index + 1) % self.fv_aimpoint_history.len();
    }

    /// Returns the newest aimpoint sample, the one an impact is matched with: the aimpoint, the
    /// cant in degrees and the position.
    ///
    /// The cursor marks the next write, so the newest sample is in the slot before it.
    pub(crate) fn latest_aimpoint(&self) -> (Point2<f32>, f32, Matrix3x1<f32>) {
        let index = (self.fv_aimpoint_history_index + self.fv_aimpoint_history.len() - 1)
            % self.fv_aimpoint_history.len();
        self.fv_aimpoint_history[index]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Marker {
    pub mot_id: u8,
    pub pattern_id: Option<u8>,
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
    fn impacts_use_latest_aimpoint_before_and_after_history_wraps() {
        let mut state = MotState::default();
        for sample in 1..=81 {
            let value = sample as f32;
            state.fv_aimpoint = Point2::new(value, -value);
            state.translation_mat = Matrix3x1::new(value, value + 1.0, value + 2.0);
            state.orientation = Rotation3::from_axis_angle(&Vector3::y_axis(), value / 100.0);
            state.push_aimpoint();
            assert_eq!(
                state.latest_aimpoint(),
                (
                    Point2::new(value, -value),
                    state.cant().to_degrees(),
                    Matrix3x1::new(value, value + 1.0, value + 2.0),
                )
            );
        }
    }

    #[test]
    fn impacts_record_the_roll_at_any_pitch() {
        let mut state = MotState::default();
        for pitch in [-30.0_f32, 0.0, 5.0] {
            for roll in [-10.0_f32, 0.0, 10.0] {
                state.orientation =
                    Rotation3::from_axis_angle(&Vector3::x_axis(), pitch.to_radians())
                        * Rotation3::from_axis_angle(&Vector3::y_axis(), roll.to_radians());
                state.push_aimpoint();
                let (_, cant, _) = state.latest_aimpoint();
                assert!(
                    (cant - roll).abs() < 0.01,
                    "pitch {pitch}, roll {roll}: {cant}"
                );
            }
        }
    }
}
