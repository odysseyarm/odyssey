//! World-space view of a scene screen's calibrated display.
//!
//! The display geometry lives in `ScreenCalibration` (the planar homography and
//! the optional measured surface grid). This module adds the scene's world frame
//! and the marker identity checks a scene needs on top of calibration validity.

use nalgebra::{Matrix3, Point2, UnitQuaternion, Vector3};
use odyssey_common::ScreenCalibrationError;

use crate::dataset::SceneScreen;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SurfaceError {
    #[error("invalid screen calibration: {0}")]
    Calibration(#[from] ScreenCalibrationError),
    #[error("invalid screen ID, marker IDs or canonical marker geometry")]
    Markers,
    #[error("UV must be finite and in [0,1]^2")]
    Uv,
    #[error("ray origin and nonzero direction must be finite")]
    Ray,
}

/// Nearest forward hit. Distance is meters regardless of input direction length.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceHit {
    pub uv: [f64; 2],
    pub position_world_m: [f64; 3],
    pub distance_m: f64,
}

/// Validated borrowed geometry. Construct once with [`SceneScreen::geometry`], then
/// reuse for rays/UV samples. Validation scans grids but queries do not allocate.
#[derive(Debug)]
pub struct ScreenGeometry<'a> {
    screen: &'a SceneScreen,
    inverse_homography: Matrix3<f64>,
    world_to_screen: UnitQuaternion<f64>,
}

impl SceneScreen {
    /// Validates untrusted calibration (including its surface) and marker identities.
    /// Markers live only in `calibration.object_points`, in physical-screen space.
    ///
    /// # Errors
    ///
    /// Returns an error when calibration geometry or marker identities are invalid.
    pub fn geometry(&self) -> Result<ScreenGeometry<'_>, SurfaceError> {
        self.calibration.validate()?;
        let points = &self.calibration.object_points;
        if !self.id.is_tracked()
            || self.marker_ids.iter().enumerate().any(|(i, id)| {
                id.trim().is_empty() || id.len() > 4096 || self.marker_ids[..i].contains(id)
            })
            || points.iter().enumerate().any(|(i, p)| {
                points[..i]
                    .iter()
                    .any(|q| (p.cast::<f64>() - q.cast::<f64>()).norm_squared() <= 1e-12)
            })
            || !points[2..].iter().any(|point| {
                (points[1].cast::<f64>() - points[0].cast::<f64>())
                    .cross(&(point.cast::<f64>() - points[0].cast::<f64>()))
                    .norm_squared()
                    > 1e-12
            })
        {
            return Err(SurfaceError::Markers);
        }
        let inverse_homography = self
            .calibration
            .homography
            .cast::<f64>()
            .try_inverse()
            .ok_or(SurfaceError::Calibration(
                ScreenCalibrationError::InvalidBounds,
            ))?;
        Ok(ScreenGeometry {
            screen: self,
            inverse_homography,
            world_to_screen: UnitQuaternion::new_normalize(
                self.calibration.rotation.quaternion().cast::<f64>(),
            ),
        })
    }
}

impl ScreenGeometry<'_> {
    /// Physical-screen meters to world meters. Calibration has rotation, no translation.
    pub fn screen_to_world(&self, point_m: [f64; 3]) -> [f64; 3] {
        self.world_to_screen
            .inverse_transform_vector(&Vector3::from(point_m))
            .into()
    }

    /// World meters to physical-screen meters, using calibration's world->screen rotation.
    pub fn world_to_screen(&self, point_m: [f64; 3]) -> [f64; 3] {
        self.world_to_screen
            .transform_vector(&Vector3::from(point_m))
            .into()
    }

    /// Canonical marker in world meters. Index follows `marker_ids` / `object_points`.
    pub fn marker_world(&self, index: usize) -> Option<[f64; 3]> {
        self.screen
            .calibration
            .object_points
            .get(index)
            .map(|p| self.screen_to_world([f64::from(p.x), f64::from(p.y), f64::from(p.z)]))
    }

    /// Inverse display mapping. Plane uses inverse homography (projective, not
    /// bilinear corner interpolation). A surface uses its prescribed triangles.
    ///
    /// # Errors
    ///
    /// Returns an error when UV lies outside [0, 1] or surface mapping fails.
    pub fn point_at_uv(&self, uv: [f64; 2]) -> Result<[f64; 3], SurfaceError> {
        if !uv.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) {
            return Err(SurfaceError::Uv);
        }
        let point = if let Some(surface) = &self.screen.calibration.surface {
            surface
                .point_at_uv(Point2::from(uv))
                .ok_or(SurfaceError::Uv)?
        } else {
            let p = self.inverse_homography * Vector3::new(uv[0], uv[1], 1.0);
            Vector3::new(p.x / p.z, p.y / p.z, 0.0)
        };
        Ok(self.screen_to_world(point.into()))
    }

    /// Nearest two-sided forward display hit. Miss, parallel or behind returns
    /// `Ok(None)`. Nonfinite inputs / zero direction return `SurfaceError::Ray`.
    /// Hit UV always lies in [0,1]^2, including boundary edges and corners.
    ///
    /// # Errors
    ///
    /// Returns an error when inputs are nonfinite or direction is zero.
    pub fn raycast(
        &self,
        origin_world_m: [f64; 3],
        direction_world: [f64; 3],
    ) -> Result<Option<SurfaceHit>, SurfaceError> {
        if !origin_world_m
            .iter()
            .chain(direction_world.iter())
            .all(|v| v.is_finite())
        {
            return Err(SurfaceError::Ray);
        }
        let scale = direction_world.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        if scale == 0.0 {
            return Err(SurfaceError::Ray);
        }
        let direction = self
            .world_to_screen
            .transform_vector(&(Vector3::from(direction_world) / scale).normalize());
        let origin = Vector3::from(self.world_to_screen(origin_world_m));
        Ok(self
            .screen
            .calibration
            .surface_hit(origin, direction)
            .map(|hit| SurfaceHit {
                uv: hit.uv.into(),
                position_world_m: self
                    .screen_to_world((origin + direction * hit.distance_m).into()),
                distance_m: hit.distance_m,
            }))
    }
}

#[cfg(test)]
mod tests;
