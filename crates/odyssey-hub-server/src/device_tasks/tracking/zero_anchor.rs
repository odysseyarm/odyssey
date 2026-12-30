//! How a zero was taken. It keeps the zero on target when the optics or the marker pattern in use
//! change.

use nalgebra::{Isometry3, Point2, Translation3, UnitQuaternion, UnitVector3};
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_cv::dynamic_calibration::MARKERS;
use odyssey_cv::foveated::{MarkerMatching, do_pnp};
use opencv_ros_camera::RosOpenCvIntrinsics;
use serde::{Deserialize, Serialize};

use super::{SeenFrame, build_markers_from_points, zero_rotation_for_pose};

/// What the camera saw when the user zeroed. When the optics or marker pattern in use change, this
/// is solved again, and the zero follows the change in pose, so the zero point stays on target
/// without zeroing again.
///
/// It is saved with the zero, so these names are in a file of the user. A zero whose anchor can't be
/// read any more is still used, but stays as it was taken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ZeroAnchor {
    pub(super) screen_id: ScreenId,
    /// Where the camera saw each marker of the pattern, as reported.
    markers: [Option<Point2<f32>>; MARKERS],
    gravity: UnitVector3<f32>,
    pose: Isometry3<f32>,
    /// The pose that `markers` alone gave when the zero was taken. Every later solve is compared
    /// with this one, so changes don't add up and going back gives the same zero again.
    solved: Isometry3<f32>,
    translation: Translation3<f32>,
    target: Point2<f32>,
    /// The optics and pattern the zero is right for.
    camera: RosOpenCvIntrinsics<f32>,
    screen: ScreenCalibration<f32>,
}

impl ZeroAnchor {
    /// For a zero at `target`, taken from `pose` while the camera saw `frame`. `None` when the frame
    /// can't be solved.
    pub(super) fn new(
        frame: &SeenFrame,
        pose: Isometry3<f32>,
        translation: Translation3<f32>,
        target: Point2<f32>,
        camera: RosOpenCvIntrinsics<f32>,
        screen: ScreenCalibration<f32>,
    ) -> Option<Self> {
        let markers = frame
            .matched
            .map(|index| index.map(|index| frame.near_points[index]));
        let solved = solve(&markers, frame.gravity, &camera, &screen)?;
        Some(Self {
            screen_id: frame.screen_id,
            markers,
            gravity: frame.gravity,
            pose,
            solved,
            translation,
            target,
            camera,
            screen,
        })
    }

    /// Whether `screen` is the calibration the zero was taken on, apart from corrected markers.
    pub(super) fn is_on(&self, screen: &ScreenCalibration<f32>) -> bool {
        let uncorrected = ScreenCalibration {
            object_points: self.screen.object_points,
            ..screen.clone()
        };
        uncorrected == self.screen
    }

    /// The zero rotation that keeps the zero point on target with this camera and pattern. `None`
    /// when it is right already or the markers give no pose with them.
    pub(super) fn rezero(
        &mut self,
        camera: &RosOpenCvIntrinsics<f32>,
        screen: &ScreenCalibration<f32>,
    ) -> Option<UnitQuaternion<f32>> {
        if *camera == self.camera && *screen == self.screen {
            return None;
        }
        let solved = solve(&self.markers, self.gravity, camera, screen)?;
        let pose = solved * self.solved.inverse() * self.pose;
        let rotation = zero_rotation_for_pose(&pose, screen, self.translation, self.target)?;
        self.camera = camera.clone();
        self.screen = screen.clone();
        Some(rotation)
    }
}

#[cfg(all(test, feature = "sim"))]
impl ZeroAnchor {
    pub(in crate::device_tasks) fn example() -> Self {
        Self {
            screen_id: ScreenId::new(1),
            markers: [Some(Point2::new(0.1, 0.2)); MARKERS],
            gravity: nalgebra::Vector3::y_axis(),
            pose: Isometry3::translation(0.6, 0.3, 2.5),
            solved: Isometry3::identity(),
            translation: Translation3::identity(),
            target: Point2::new(0.5, 0.5),
            camera: RosOpenCvIntrinsics::from_params(12645.0, 0.0, 12645.0, 10240.0, 7680.0),
            screen: odyssey_sim::synthetic_screen_calibration(),
        }
    }
}

/// The pose that these markers alone give.
fn solve(
    markers: &[Option<Point2<f32>>; MARKERS],
    gravity: UnitVector3<f32>,
    camera: &RosOpenCvIntrinsics<f32>,
    screen: &ScreenCalibration<f32>,
) -> Option<Isometry3<f32>> {
    let points: Vec<_> = markers.iter().flatten().copied().collect();
    let mut index = 0..points.len();
    let nf = markers.map(|marker| marker.and_then(|_| index.next()));
    do_pnp(
        MarkerMatching {
            nf,
            wf: [None; MARKERS],
        },
        &build_markers_from_points(&points, camera, None),
        &[],
        gravity,
        &screen.object_points,
    )
}
