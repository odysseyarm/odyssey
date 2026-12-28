//! Renderer-neutral synthetic scene labels. No tracker state or rendered pixels live here.

use std::collections::HashSet;

use nalgebra::{Quaternion, UnitQuaternion, Vector3};
use odyssey_common::{ScreenCalibration, ScreenId};
use serde::{Deserialize, Serialize};

pub const SCENE_SCHEMA_VERSION: u32 = 1;

/// World and camera axes are +X right, +Y down, +Z forward.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SceneCoordinateBasis {
    ScreenXRightYDownZForward,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDescription {
    pub schema_version: u32,
    pub provenance: String,
    pub coordinate_basis: SceneCoordinateBasis,
    pub screens: Vec<SceneScreen>,
    pub cameras: Vec<SceneCamera>,
    pub frames: Vec<SceneFrame>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneScreen {
    pub id: ScreenId,
    /// Planar fit plus, optionally, the measured display surface the tracker uses.
    pub calibration: ScreenCalibration<f32>,
    /// Stable identities, in `calibration.object_points` order. Geometry is not duplicated.
    pub marker_ids: [String; 6],
}

impl SceneScreen {
    /// A calibrated screen with marker identities derived from its ID.
    pub fn from_calibration(id: ScreenId, calibration: ScreenCalibration<f32>) -> Self {
        Self {
            id,
            calibration,
            marker_ids: std::array::from_fn(|index| format!("screen-{}-marker-{index}", id.get())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneCamera {
    pub id: String,
    pub source_id: String,
    pub image_size_px: [u32; 2],
    /// Row-major OpenCV pinhole matrix. Pixels have a top-left origin.
    pub intrinsics: [[f64; 3]; 3],
    /// OpenCV k1, k2, p1, p2, k3 coefficients.
    pub distortion: [f64; 5],
    /// Image sensor effects applied to renders. `None` renders ideal light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor: Option<SceneSensor>,
}

/// Renderer sensor model. Rendered linear intensity 1.0 is a full well, so
/// brighter light saturates. Values should come from a measured sensor.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneSensor {
    /// Gaussian point spread, standard deviation in pixels.
    pub blur_sigma_px: f64,
    /// Electrons at saturation. Sets shot noise relative to signal.
    pub full_well_electrons: f64,
    pub read_noise_electrons: f64,
    /// ADC resolution, 1..=16 bits.
    pub bit_depth: u8,
    pub seed: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneFrame {
    pub id: String,
    pub elapsed_us: u64,
    /// Zero means instantaneous exposure, not an unknown exposure duration.
    pub exposure_us: u64,
    pub camera_id: String,
    pub camera_to_world: ScenePose,
    /// Geometry visibility labels, independent of dropped/noisy detector observations.
    pub visible_marker_ids: Vec<String>,
    pub truth: SceneTruth,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenePose {
    pub position_m: [f64; 3],
    /// Unit quaternion rotating camera vectors into world space, in x,y,z,w order.
    pub orientation_xyzw: [f64; 4],
}

/// Independent labels in Odyssey client coordinates: world X, negated world Y and Z.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneTruth {
    pub aimpoint: [f64; 2],
    pub position_m: Option<[f64; 3]>,
    pub screen_id: ScreenId,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DatasetError {
    #[error("unsupported scene schema or missing provenance")]
    Schema,
    #[error("scene requires screens, cameras and frames")]
    Empty,
    #[error("invalid screen or marker geometry, or duplicate ID")]
    Geometry,
    #[error("invalid camera calibration or duplicate camera ID")]
    Camera,
    #[error("invalid frame, exposure, pose, truth or label reference")]
    Frame,
    #[error("invalid calibrated surface: {0}")]
    Surface(#[from] crate::surface::SurfaceError),
    #[error("camera forward ray misses selected target screen")]
    TargetMiss,
    #[error("scene asset calibration or tagged geometry differs from scene")]
    AssetIdentity,
}

impl SceneDescription {
    /// Validates labels before handing them to another renderer or model backend.
    ///
    /// # Errors
    ///
    /// Returns an error when scene metadata, geometry, camera data, or frame labels are invalid.
    pub fn validate(&self) -> Result<(), DatasetError> {
        self.validate_with_labels(true)
    }

    fn validate_with_labels(&self, labels: bool) -> Result<(), DatasetError> {
        let valid_id = |id: &str| !id.trim().is_empty() && id.len() <= 4096;
        let finite = |values: &[f64]| values.iter().all(|value| value.is_finite());
        if self.schema_version != SCENE_SCHEMA_VERSION || !valid_id(&self.provenance) {
            return Err(DatasetError::Schema);
        }
        if self.screens.is_empty() || self.cameras.is_empty() || self.frames.is_empty() {
            return Err(DatasetError::Empty);
        }
        let mut screen_ids = HashSet::new();
        let mut marker_ids = HashSet::new();
        for screen in &self.screens {
            if !screen_ids.insert(screen.id) {
                return Err(DatasetError::Geometry);
            }
            screen.geometry()?;
            for id in &screen.marker_ids {
                if !marker_ids.insert(id.as_str()) {
                    return Err(DatasetError::Geometry);
                }
            }
        }
        let mut camera_ids = HashSet::new();
        for camera in &self.cameras {
            if !valid_id(&camera.id)
                || !valid_id(&camera.source_id)
                || !camera_ids.insert(camera.id.as_str())
                || camera.image_size_px.contains(&0)
                || !camera.intrinsics.iter().all(|row| finite(row))
                || !finite(&camera.distortion)
                || camera.intrinsics[0][0] <= 0.0
                || camera.intrinsics[1][1] <= 0.0
                || camera.intrinsics[1][0] != 0.0
                || camera.intrinsics[2][0] != 0.0
                || camera.intrinsics[2][1] != 0.0
                || camera.intrinsics[2][2].total_cmp(&1.0).is_ne()
                || camera.sensor.is_some_and(|sensor| {
                    !sensor.blur_sigma_px.is_finite()
                        || sensor.blur_sigma_px < 0.0
                        || !sensor.full_well_electrons.is_finite()
                        || sensor.full_well_electrons < 1.0
                        || !sensor.read_noise_electrons.is_finite()
                        || sensor.read_noise_electrons < 0.0
                        || !(1..=16).contains(&sensor.bit_depth)
                })
            {
                return Err(DatasetError::Camera);
            }
        }
        let mut frame_ids = HashSet::new();
        let mut previous = 0;
        for frame in &self.frames {
            let pose = &frame.camera_to_world;
            let mut visible = HashSet::new();
            if !valid_id(&frame.id)
                || !frame_ids.insert(frame.id.as_str())
                || frame.elapsed_us < previous
                || !camera_ids.contains(frame.camera_id.as_str())
                || frame.elapsed_us.checked_add(frame.exposure_us).is_none()
                || !pose.is_valid()
                || (labels
                    && (!finite(&frame.truth.aimpoint)
                        || frame
                            .truth
                            .position_m
                            .as_ref()
                            .is_some_and(|position| !finite(position))))
                || !screen_ids.contains(&frame.truth.screen_id)
                || (labels
                    && frame.visible_marker_ids.iter().any(|id| {
                        !marker_ids.contains(id.as_str()) || !visible.insert(id.as_str())
                    }))
            {
                return Err(DatasetError::Frame);
            }
            previous = frame.elapsed_us;
        }
        Ok(())
    }

    /// Recomputes geometry-only labels after authoring edits, preserving target screen IDs.
    ///
    /// Distorted camera frusta and intervening display surfaces determine marker visibility.
    /// Failure leaves every frame label unchanged. No production tracker is involved.
    ///
    /// # Errors
    ///
    /// Returns an error when scene geometry, camera data, or frame metadata is invalid.
    pub fn relabel(&mut self) -> Result<(), DatasetError> {
        self.relabel_geometry(None)
    }

    /// Recomputes labels with static opaque GLB environment occlusion. Asset metadata
    /// must match authoritative calibration. Failure leaves labels unchanged.
    ///
    /// # Errors
    ///
    /// Returns an error when scene geometry is invalid or asset metadata does not match.
    pub fn relabel_with_asset(
        &mut self,
        asset: &crate::scene_asset::SceneAsset,
    ) -> Result<(), DatasetError> {
        self.relabel_geometry(Some(asset))
    }

    fn relabel_geometry(
        &mut self,
        asset: Option<&crate::scene_asset::SceneAsset>,
    ) -> Result<(), DatasetError> {
        self.validate_with_labels(false)?;
        if let Some(asset) = asset {
            asset
                .validate_scene(self)
                .map_err(|_identity_mismatch| DatasetError::AssetIdentity)?;
        }
        let geometries = self
            .screens
            .iter()
            .map(SceneScreen::geometry)
            .collect::<Result<Vec<_>, _>>()?;
        let mut labels = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            let pose = &frame.camera_to_world;
            let rotation = pose.rotation();
            let direction = rotation.transform_vector(&Vector3::z()).into();
            let target = self
                .screens
                .iter()
                .position(|s| s.id == frame.truth.screen_id)
                .ok_or(DatasetError::Frame)?;
            let hit = geometries[target]
                .raycast(pose.position_m, direction)?
                .ok_or(DatasetError::TargetMiss)?;
            let camera = self
                .cameras
                .iter()
                .find(|camera| camera.id == frame.camera_id)
                .ok_or(DatasetError::Frame)?;
            let mut visible = Vec::new();
            for (screen, geometry) in self.screens.iter().zip(&geometries) {
                for (index, id) in screen.marker_ids.iter().enumerate() {
                    let marker = geometry.marker_world(index).ok_or(DatasetError::Geometry)?;
                    if camera.project_world(pose, marker).is_none()
                        || asset
                            .is_some_and(|asset| asset.occludes_segment(pose.position_m, marker))
                    {
                        continue;
                    }
                    let delta = Vector3::from(marker) - Vector3::from(pose.position_m);
                    let distance = delta.norm();
                    let mut occluded = false;
                    for surface in &geometries {
                        if surface
                            .raycast(pose.position_m, delta.into())?
                            .is_some_and(|hit| hit.distance_m < distance - 1e-6)
                        {
                            occluded = true;
                            break;
                        }
                    }
                    if !occluded {
                        visible.push(id.clone());
                    }
                }
            }
            let [x, y, z] = pose.position_m;
            labels.push((
                SceneTruth {
                    aimpoint: hit.uv,
                    position_m: Some([x, -y, -z]),
                    screen_id: frame.truth.screen_id,
                },
                visible,
            ));
        }
        for (frame, (truth, visible)) in self.frames.iter_mut().zip(labels) {
            frame.truth = truth;
            frame.visible_marker_ids = visible;
        }
        Ok(())
    }
}

impl ScenePose {
    fn quaternion(&self) -> Quaternion<f64> {
        let [x, y, z, w] = self.orientation_xyzw;
        Quaternion::new(w, x, y, z)
    }

    /// Whether the position is finite and the orientation is a unit quaternion.
    pub(crate) fn is_valid(&self) -> bool {
        self.position_m.iter().all(|value| value.is_finite())
            && (self.quaternion().norm() - 1.0).abs() <= 1e-6
    }

    /// The rotation from the camera's axes to those of the world.
    pub fn rotation(&self) -> UnitQuaternion<f64> {
        UnitQuaternion::new_normalize(self.quaternion())
    }
}

impl SceneCamera {
    /// OpenCV projection including k1,k2,p1,p2,k3 distortion. None means behind/outside.
    pub fn project_world(&self, pose: &ScenePose, point_world_m: [f64; 3]) -> Option<[f64; 2]> {
        project_world(
            self.image_size_px,
            &self.intrinsics,
            &self.distortion,
            pose,
            point_world_m,
        )
    }
}

/// [`SceneCamera::project_world`] for optics that are not part of a scene, such
/// as a simulated unit's own camera configuration.
pub fn project_world(
    image_size_px: [u32; 2],
    intrinsics: &[[f64; 3]; 3],
    distortion: &[f64; 5],
    pose: &ScenePose,
    point_world_m: [f64; 3],
) -> Option<[f64; 2]> {
    let local = pose
        .rotation()
        .inverse_transform_vector(&(Vector3::from(point_world_m) - Vector3::from(pose.position_m)));
    if local.z <= 0.0 {
        return None;
    }
    let x = local.x / local.z;
    let y = local.y / local.z;
    let r2 = x * x + y * y;
    let [k1, k2, p1, p2, k3] = *distortion;
    let radial = 1.0 + r2 * (k1 + r2 * (k2 + r2 * k3));
    let dx = x * radial + 2.0 * p1 * x * y + p2 * (r2 + 2.0 * x * x);
    let dy = y * radial + p1 * (r2 + 2.0 * y * y) + 2.0 * p2 * x * y;
    let u = intrinsics[0][0] * dx + intrinsics[0][1] * dy + intrinsics[0][2];
    let v = intrinsics[1][1] * dy + intrinsics[1][2];
    (u.is_finite()
        && v.is_finite()
        && (0.0..f64::from(image_size_px[0])).contains(&u)
        && (0.0..f64::from(image_size_px[1])).contains(&v))
    .then_some([u, v])
}
