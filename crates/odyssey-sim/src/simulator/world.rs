//! The simulated room: the screens, their marker patterns, and what a camera at a given pose
//! sees of them.
//!
//! Projection lands on the sensor's report grid (see `SensorModel::report_grid`), so a
//! position here is in report units, 1/64 native px for the PAG7665QN. `targets` keeps each
//! marker's distance for the brightness model in `plant.rs`. `markers` is the ideal report
//! for units without a plant.

use nalgebra::{Matrix3, Point2, Point3, UnitQuaternion, Vector3};
use odyssey_common::{EDGE_MARKERS, MARKER_PATTERN_LEN, ScreenCalibration, ScreenId};
use odyssey_protocol::MarkersReport;
use odyssey_protocol::v1::CameraConfig;

use super::SimError;
use crate::dataset::{ScenePose, SceneScreen, project_world};

const WIDTH: f32 = 1.2;
const HEIGHT: f32 = 0.675;
const AIM_DISTANCE_M: f64 = 2.0;
const MAX_SCREENS: usize = ScreenId::COUNT;

/// Screen ID 0 of a simulator nobody has given screens. No user calibration files
/// should be overwritten. `Aim` views its physical XY plane from two meters away.
pub fn synthetic_screen_calibration() -> ScreenCalibration<f32> {
    screen_calibration(WIDTH, HEIGHT)
}

fn screen_calibration(width: f32, height: f32) -> ScreenCalibration<f32> {
    ScreenCalibration {
        marker_power: odyssey_common::MarkerPower::default(),
        surface: None,
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::new(1.0 / width, 0.0, 0.0, 0.0, 1.0 / height, 0.0, 0.0, 0.0, 1.0),
        object_points: EDGE_MARKERS
            .map(|[x, y]| Point3::new(x as f32 * width, y as f32 * height, 0.0)),
    }
}

/// A marker the sensor can see.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Marker {
    /// Units of the sensor's report grid.
    pub(crate) px: [f64; 2],
    pub(crate) distance_m: f64,
}

/// The displays the units look at.
pub(crate) struct World {
    screens: Vec<SceneScreen>,
    /// Every screen's markers in world meters, kept so a report does not
    /// revalidate the screens.
    markers: Vec<[f64; 3]>,
}

impl World {
    pub(crate) fn new(screens: Vec<SceneScreen>) -> Result<Self, SimError> {
        if screens.len() > MAX_SCREENS {
            return Err(SimError::InvalidInput("too many screens"));
        }
        let mut markers = Vec::with_capacity(screens.len() * MARKER_PATTERN_LEN);
        for (index, screen) in screens.iter().enumerate() {
            if screens[..index].iter().any(|other| other.id == screen.id) {
                return Err(SimError::InvalidInput("duplicate screen ID"));
            }
            let geometry = screen
                .geometry()
                .map_err(|_error| SimError::InvalidInput("invalid screen calibration"))?;
            markers
                .extend((0..MARKER_PATTERN_LEN).filter_map(|marker| geometry.marker_world(marker)));
        }
        Ok(Self { screens, markers })
    }

    pub(crate) fn synthetic() -> Self {
        Self::new(vec![SceneScreen::from_calibration(
            ScreenId::new(0),
            synthetic_screen_calibration(),
        )])
        .expect("the synthetic screen is a valid calibration")
    }

    /// One screen `width` by `height` meters with the synthetic marker layout.
    #[cfg(test)]
    pub(crate) fn sized(width: f32, height: f32) -> Self {
        Self::new(vec![SceneScreen::from_calibration(
            ScreenId::new(0),
            screen_calibration(width, height),
        )])
        .expect("a positive screen size is a valid calibration")
    }

    /// The camera pose squarely in front of `uv` on the first screen.
    pub(crate) fn aim_pose(&self, uv: [f32; 2]) -> Option<ScenePose> {
        let screen = self.screens.first()?;
        let geometry = screen.geometry().ok()?;
        let target = geometry
            .point_at_uv([f64::from(uv[0]), f64::from(uv[1])])
            .ok()?;
        let back = geometry.screen_to_world([0.0, 0.0, -AIM_DISTANCE_M]);
        let facing = screen.calibration.rotation.inverse();
        Some(ScenePose {
            position_m: std::array::from_fn(|axis| target[axis] + back[axis]),
            orientation_xyzw: [facing.i, facing.j, facing.k, facing.w].map(f64::from),
        })
    }

    /// The markers `pose` sees through `config` on a report grid of `grid` units, in
    /// no particular order, as the sensor reports its blobs.
    pub(crate) fn targets(
        &self,
        pose: &ScenePose,
        camera: &CameraConfig,
        grid: [u32; 2],
    ) -> Vec<Marker> {
        let k = camera.matrix.map(f64::from);
        let intrinsics = [[k[0], k[1], k[2]], [0.0, k[4], k[5]], [0.0, 0.0, 1.0]];
        let distortion = camera.distortion.map(f64::from);
        self.markers
            .iter()
            .filter_map(|marker| {
                let [u, v] = project_world(grid, &intrinsics, &distortion, pose, *marker)?;
                ((1.0..=f64::from(grid[0] - 1)).contains(&u)
                    && (1.0..=f64::from(grid[1] - 1)).contains(&v))
                .then(|| Marker {
                    px: [u, v],
                    distance_m: (Vector3::from(*marker) - Vector3::from(pose.position_m)).norm(),
                })
            })
            .collect()
    }

    /// What an ideal sensor reports from `pose`: every visible marker at its
    /// rounded position.
    pub(crate) fn markers(
        &self,
        timestamp: u32,
        pose: &ScenePose,
        camera: &CameraConfig,
        grid: [u32; 2],
    ) -> MarkersReport {
        let mut points = [Point2::origin(); 16];
        for (slot, marker) in points.iter_mut().zip(self.targets(pose, camera, grid)) {
            *slot = Point2::new(marker.px[0].round() as u16, marker.px[1].round() as u16);
        }
        MarkersReport { timestamp, points }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: [u32; 2] = [640, 480];

    fn camera() -> CameraConfig {
        CameraConfig {
            matrix: [500.0, 0.0, 320.0, 0.0, 500.0, 240.0, 0.0, 0.0, 1.0],
            distortion: [0.0; 5],
        }
    }

    #[test]
    fn aiming_at_a_point_centers_it_in_the_image() {
        let world = World::synthetic();
        let pose = world.aim_pose([0.5, 0.0]).unwrap();
        // Marker 3 sits at the top center of the screen, where the camera aims.
        let report = world.markers(0, &pose, &camera(), GRID);
        assert!(report.points.contains(&Point2::new(320, 240)));
        assert_eq!(
            report
                .points
                .iter()
                .filter(|p| **p != Point2::origin())
                .count(),
            6
        );
    }

    #[test]
    fn a_rotated_screen_is_aimed_at_along_its_own_normal() {
        let mut calibration = synthetic_screen_calibration();
        calibration.rotation = UnitQuaternion::from_euler_angles(0.2, -0.4, 0.1);
        let rotated = World::new(vec![SceneScreen::from_calibration(
            ScreenId::new(0),
            calibration,
        )])
        .unwrap();
        let flat = World::synthetic();
        let pose = rotated.aim_pose([0.3, 0.55]).unwrap();
        assert_eq!(
            rotated.markers(0, &pose, &camera(), GRID).points,
            flat.markers(0, &flat.aim_pose([0.3, 0.55]).unwrap(), &camera(), GRID)
                .points
        );
    }

    #[test]
    fn invalid_worlds_are_rejected() {
        let screen =
            SceneScreen::from_calibration(ScreenId::new(0), synthetic_screen_calibration());
        assert!(World::new(vec![screen.clone(), screen]).is_err());
        let mut degenerate = synthetic_screen_calibration();
        degenerate.object_points = [Point3::origin(); 6];
        assert!(
            World::new(vec![SceneScreen::from_calibration(
                ScreenId::new(0),
                degenerate
            )])
            .is_err()
        );
        assert!(
            World::new(Vec::new())
                .unwrap()
                .aim_pose([0.5, 0.5])
                .is_none()
        );
    }
}
