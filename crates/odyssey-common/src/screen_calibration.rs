//! Per-screen calibration: the screen's orientation, marker positions and display mapping.
//!
//! [`ScreenCalibration`] is what autocalibration writes and the hub loads for each screen id.
//! It maps an aim ray in physical screen space to a point on the display.

use nalgebra::{Point2, RealField, Scalar};
use num::FromPrimitive;
use num::traits::Float;

#[cfg(feature = "std")]
use crate::screen_surface::{ScreenSurface, ScreenSurfaceError, SurfaceHit, plane_hit};

/// Highest screen id a hub tracks. Ids run `0..=MAX_SCREEN_ID`.
pub const MAX_SCREEN_ID: u8 = 5;
/// Number of markers in the pattern shown on a screen.
pub const MARKER_PATTERN_LEN: usize = 6;

/// The usual marker places, three along the top edge of the picture and three along the bottom
/// one, as fractions of its width and height from the top left.
///
/// They are in the order that the tracker needs in [`ScreenCalibration::object_points`].
///
/// Since: Unreleased.
pub const EDGE_MARKERS: [[f64; 2]; MARKER_PATTERN_LEN] = [
    [0.2, 1.0],
    [0.2, 0.0],
    [0.8, 0.0],
    [0.5, 0.0],
    [0.5, 1.0],
    [0.8, 1.0],
];

/// The name of the file that holds the calibration of screen `id`.
///
/// Since: Unreleased.
#[cfg(feature = "std")]
pub fn screen_file_name(id: u8) -> String {
    format!("screen_{id}.json")
}

/// How hard the markers behind a screen are driven. The tracker's exposure depends on it: the
/// high-power markers are many times brighter than the low-power ones at the same distance.
///
/// Since: Unreleased.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkerPower {
    /// The low-power markers, for a TV or monitor an arm's length or a few meters away.
    #[default]
    Low,
    /// The high-power markers (the third wire connected), for a projector's long throw.
    High,
}

impl MarkerPower {
    /// LED drive current in mA. The marker board's ISET table sets 20 mA for the low-power
    /// LED (pin 1 cathode) and the firmware selects 380 mA (SET1=H, SET0=L) for the high-power
    /// LED (pin 3 cathode).
    ///
    /// Since: Unreleased.
    pub const fn drive_ma(self) -> f32 {
        match self {
            Self::Low => 20.0,
            Self::High => 380.0,
        }
    }

    /// Radiant intensity in mW/sr at [`Self::drive_ma`], on axis.
    ///
    /// The low-power LED is the Würth Elektronik 15414185AA211 (WL-SITW). Its datasheet lists
    /// 15 and 40 mW/sr at 100 mA, and this uses 40. The radiant intensity curve rises about
    /// linearly with current, so 20 mA gives 8 mW/sr.
    ///
    /// The high-power enclosure CAD names the OSRAM SFH 4716AS A01. Its datasheet gives
    /// 280 mW/sr typical at 1 A for a 10 ms pulse, and this scales that value linearly to
    /// 380 mA. The part number comes from a CAD file name, not from the board's parts list.
    ///
    /// These values predict a relative screen change, not the camera's absolute exposure.
    /// Neither has been measured on a tracker.
    ///
    /// Since: Unreleased.
    pub const fn radiant_intensity_mw_sr(self) -> f32 {
        match self {
            Self::Low => 40.0 * self.drive_ma() / 100.0,
            Self::High => 280.0 * self.drive_ma() / 1000.0,
        }
    }

    /// How many times brighter than the low-power markers these are, at the same distance.
    ///
    /// Since: Unreleased.
    pub const fn relative_intensity(self) -> f32 {
        self.radiant_intensity_mw_sr() / Self::Low.radiant_intensity_mw_sr()
    }

    /// What a new calibration starts with for a projected picture or a flat screen.
    ///
    /// Since: Unreleased.
    pub const fn suggested(projector: bool) -> Self {
        if projector { Self::High } else { Self::Low }
    }
}

/// Calibration of one screen: its orientation, marker positions and display mapping.
///
/// `rotation` transforms coordinates from world space to physical screen space.
///
/// `object_points` are the marker positions in meters in physical screen space, where the
/// screen lies on the XY plane.
///
/// `homography` maps physical screen space to the unit square: `(x, y)` in meters to
/// `(x', y')` with `x', y' ∈ [0, 1]`. It is the planar fit of the display.
///
/// `surface`, when present, is the measured display: it replaces the plane and
/// homography for aim mapping wherever the aim ray hits it.
///
/// `marker_power` is how the markers are wired. Calibrations saved before it existed read as
/// [`MarkerPower::Low`].
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(not(feature = "std"), derive(Copy))]
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenCalibration<F: Float + FromPrimitive + Scalar + RealField> {
    #[cfg_attr(feature = "serde", serde(default))]
    pub rotation: nalgebra::UnitQuaternion<F>,
    pub homography: nalgebra::Matrix3<F>,
    pub object_points: [nalgebra::Point3<F>; MARKER_PATTERN_LEN],
    #[cfg_attr(feature = "serde", serde(default))]
    pub marker_power: MarkerPower,
    #[cfg(feature = "std")]
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub surface: Option<ScreenSurface>,
}

impl<F: Float + FromPrimitive + Scalar + RealField> ScreenCalibration<F> {
    pub fn cast<G>(&self) -> ScreenCalibration<G>
    where
        G: Float + FromPrimitive + Scalar + RealField,
        F: simba::scalar::SubsetOf<G>,
    {
        ScreenCalibration {
            rotation: self.rotation.cast(),
            homography: self.homography.cast(),
            object_points: self.object_points.map(nalgebra::OPoint::cast),
            marker_power: self.marker_power,
            #[cfg(feature = "std")]
            surface: self.surface.clone(),
        }
    }

    /// How bright the markers look from `camera` (a position in physical-screen space, meters),
    /// as a multiple of a low-power marker one meter away: the power's relative intensity over
    /// the squared mean distance to the six markers.
    ///
    /// Since: Unreleased.
    #[cfg(feature = "std")]
    pub fn marker_brightness(&self, camera: &nalgebra::Vector3<F>) -> f32 {
        let camera = camera.map(as_f64);
        let mean = self
            .object_points
            .iter()
            .map(|p| (p.coords.map(as_f64) - camera).norm())
            .sum::<f64>()
            / MARKER_PATTERN_LEN as f64;
        let meters = mean.max(0.05) as f32;
        self.marker_power.relative_intensity() / (meters * meters)
    }

    /// Aim on the display for a ray in physical-screen space.
    ///
    /// With a surface: the nearest hit on it, inside `[0, 1]^2`. Without one, or
    /// when the ray misses it: the `z = 0` plane through `homography`, which may
    /// fall outside the unit square (off-screen aim). The distance is along the
    /// ray in units of `direction`'s length, matching the planar path. It is
    /// negative when the ray points away from that plane, and the aim is then
    /// behind `origin`. The tracker needs that aim to notice that it has turned
    /// past this screen's edge; callers that show or score an aim must drop it.
    #[cfg(feature = "std")]
    pub fn aim_from_ray(
        &self,
        origin: &nalgebra::Vector3<F>,
        direction: &nalgebra::Vector3<F>,
    ) -> Option<(Point2<F>, F)> {
        if let Some(surface) = &self.surface
            && let Some(hit) = surface.raycast(origin.map(as_f64), direction.map(as_f64))
        {
            let length = as_f64(direction.norm());
            return Some((
                hit.uv.map(|v| F::from_f64(v).unwrap_or_else(F::nan)),
                F::from_f64(hit.distance_m / length)?,
            ));
        }
        let t = -origin.z / direction.z;
        let intersection = origin + direction.scale(t);
        Some((
            self.homography
                .transform_point(&Point2::new(intersection.x, intersection.y)),
            t,
        ))
    }

    /// Physical-screen point shown at `uv`, on the surface when present.
    #[cfg(feature = "std")]
    pub fn point_at_uv(&self, uv: Point2<F>) -> Option<nalgebra::Point3<F>> {
        if let Some(surface) = &self.surface {
            let uv = uv.map(as_f64);
            return surface
                .point_at_uv(uv)
                .map(|p| nalgebra::Point3::from(p.map(|v| F::from_f64(v).unwrap_or_else(F::nan))));
        }
        let p = self.homography.try_inverse()?.transform_point(&uv);
        Some(nalgebra::Point3::new(p.x, p.y, F::zero()))
    }

    /// Nearest display hit inside `[0, 1]^2`, with distance in meters. Unlike
    /// [`Self::aim_from_ray`], a miss is `None`. Used for reference labels.
    #[cfg(feature = "std")]
    pub fn surface_hit(
        &self,
        origin: nalgebra::Vector3<f64>,
        direction: nalgebra::Vector3<f64>,
    ) -> Option<SurfaceHit> {
        match &self.surface {
            Some(surface) => surface.raycast(origin, direction),
            None => plane_hit(&self.homography.map(as_f64), origin, direction),
        }
    }
}

#[cfg(feature = "std")]
fn as_f64<F: num::ToPrimitive + Copy>(value: F) -> f64 {
    value.to_f64().unwrap_or(f64::NAN)
}

/// Corners of the picture on a screen, in meters.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenCorners<F: Scalar> {
    pub top_left: Point2<F>,
    pub top_right: Point2<F>,
    pub bottom_left: Point2<F>,
    pub bottom_right: Point2<F>,
}

impl<F: Scalar> ScreenCorners<F> {
    /// All four, for code that treats them alike.
    ///
    /// Since: Unreleased.
    pub fn points(self) -> [Point2<F>; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_left,
            self.bottom_right,
        ]
    }
}

impl<F: Float + FromPrimitive + Scalar + RealField> ScreenCalibration<F> {
    /// Where the corners of the picture are.
    ///
    /// Returns `None` for a singular homography, non-finite corners, or a
    /// projective horizon crossing the unit square.
    pub fn bounds(&self) -> Option<ScreenCorners<F>> {
        let zero = <F as num::Zero>::zero();
        let one = <F as num::One>::one();
        let inv_homography = self.homography.try_inverse()?;
        let mut corners = [
            Point2::new(zero, zero),
            Point2::new(one, zero),
            Point2::new(zero, one),
            Point2::new(one, one),
        ];
        let mut positive_side = None;
        for corner in &mut corners {
            let homogeneous = inv_homography * nalgebra::Vector3::new(corner.x, corner.y, one);
            let positive = homogeneous.z > zero;
            if homogeneous.z == zero
                || !homogeneous.iter().all(|&v| Float::is_finite(v))
                || positive_side.is_some_and(|side| side != positive)
            {
                return None;
            }
            positive_side = Some(positive);
            *corner = Point2::new(homogeneous.x / homogeneous.z, homogeneous.y / homogeneous.z);
            if !Float::is_finite(corner.x) || !Float::is_finite(corner.y) {
                return None;
            }
        }
        let [top_left, top_right, bottom_left, bottom_right] = corners;
        Some(ScreenCorners {
            top_left,
            top_right,
            bottom_left,
            bottom_right,
        })
    }

    /// Width and height of the display in meters, or `None` when it has no [`Self::bounds`]. Opposite
    /// edges are averaged.
    ///
    /// Since: Unreleased.
    pub fn picture_size(&self) -> Option<(F, F)> {
        let ScreenCorners {
            top_left,
            top_right,
            bottom_left,
            bottom_right,
        } = self.bounds()?;
        let half = <F as FromPrimitive>::from_f32(0.5)?;
        Some((
            ((top_right - top_left).norm() + (bottom_right - bottom_left).norm()) * half,
            ((bottom_left - top_left).norm() + (bottom_right - top_right).norm()) * half,
        ))
    }
}

/// Invalid persisted screen calibration data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenCalibrationError {
    NonFiniteCoordinates,
    InvalidBounds,
    InvalidRotation,
    #[cfg(feature = "std")]
    Surface(ScreenSurfaceError),
}

impl core::fmt::Display for ScreenCalibrationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::NonFiniteCoordinates => "screen calibration contains non-finite coordinates",
            Self::InvalidBounds => "screen calibration has singular or infinite bounds",
            Self::InvalidRotation => "screen calibration rotation is not a finite unit quaternion",
            #[cfg(feature = "std")]
            Self::Surface(error) => return write!(f, "screen calibration surface: {error}"),
        })
    }
}

impl core::error::Error for ScreenCalibrationError {}

impl ScreenCalibration<f32> {
    /// Checks data loaded from an untrusted calibration file before use by the
    /// tracker. Deserialization alone does not enforce these numeric invariants.
    ///
    /// # Errors
    /// Returns an error when coordinates, bounds, rotation, or surface are invalid.
    pub fn validate(&self) -> Result<(), ScreenCalibrationError> {
        if !self.homography.iter().all(|v| v.is_finite())
            || !self
                .object_points
                .iter()
                .all(|p| p.iter().all(|v| v.is_finite()))
        {
            return Err(ScreenCalibrationError::NonFiniteCoordinates);
        }
        if self.bounds().is_none() {
            return Err(ScreenCalibrationError::InvalidBounds);
        }
        let rotation = self.rotation.quaternion();
        // Allow f32 serialization/normalization roundoff, not arbitrary scales.
        if !rotation.coords.iter().all(|v| v.is_finite())
            || (rotation.norm_squared() - 1.0).abs() > 1e-4
        {
            return Err(ScreenCalibrationError::InvalidRotation);
        }
        #[cfg(feature = "std")]
        if let Some(surface) = &self.surface {
            surface
                .validate()
                .map_err(ScreenCalibrationError::Surface)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::{Matrix3, Point3, UnitQuaternion};

    use super::*;

    #[test]
    fn bounds_reject_singular_and_infinite_corners() {
        let mut calibration = ScreenCalibration {
            marker_power: MarkerPower::default(),
            rotation: UnitQuaternion::<f32>::identity(),
            homography: Matrix3::zeros(),
            object_points: [Point3::origin(); MARKER_PATTERN_LEN],
            surface: None,
        };
        assert!(calibration.bounds().is_none());
        // Inverse maps the right-hand corners to z = 0.
        calibration.homography = Matrix3::new(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0);
        assert!(calibration.bounds().is_none());
        // All four corners are finite but the horizon crosses the interior.
        calibration.homography = Matrix3::new(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 1.0);
        assert!(calibration.bounds().is_none());
        calibration.homography = Matrix3::new(0.5, 0.0, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 1.0);
        assert_eq!(
            calibration.bounds().unwrap(),
            ScreenCorners {
                top_left: Point2::new(0.0, 0.0),
                top_right: Point2::new(2.0, 0.0),
                bottom_left: Point2::new(0.0, 4.0),
                bottom_right: Point2::new(2.0, 4.0),
            }
        );
    }

    #[test]
    fn validation_rejects_bad_markers_and_unnormalized_rotations() {
        let mut calibration = ScreenCalibration {
            marker_power: MarkerPower::default(),
            rotation: UnitQuaternion::<f32>::identity(),
            homography: Matrix3::identity(),
            object_points: [Point3::origin(); MARKER_PATTERN_LEN],
            surface: None,
        };
        assert_eq!(calibration.validate(), Ok(()));
        calibration.object_points[0].x = f32::NAN;
        assert_eq!(
            calibration.validate(),
            Err(ScreenCalibrationError::NonFiniteCoordinates)
        );
        calibration.object_points[0].x = 0.0;
        calibration.rotation =
            UnitQuaternion::new_unchecked(nalgebra::Quaternion::new(2.0, 0.0, 0.0, 0.0));
        assert_eq!(
            calibration.validate(),
            Err(ScreenCalibrationError::InvalidRotation)
        );
    }
}

#[cfg(test)]
mod marker_power_tests {
    use super::{MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration};

    #[test]
    fn low_power_is_the_unit_and_high_power_is_brighter() {
        assert!((MarkerPower::Low.relative_intensity() - 1.0).abs() < f32::EPSILON);
        assert!(MarkerPower::High.relative_intensity() > 1.0);
    }

    #[cfg(feature = "std")]
    #[test]
    fn marker_brightness_falls_with_distance_squared_and_rises_with_power() {
        let mut cal = ScreenCalibration::<f32> {
            marker_power: MarkerPower::Low,
            rotation: nalgebra::UnitQuaternion::identity(),
            homography: nalgebra::Matrix3::identity(),
            object_points: [nalgebra::Point3::origin(); MARKER_PATTERN_LEN],
            surface: None,
        };
        let at = |z| nalgebra::Vector3::new(0.0, 0.0, z);
        let near = cal.marker_brightness(&at(1.0));
        assert!((near - 1.0).abs() < 1e-6);
        assert!((cal.marker_brightness(&at(2.0)) - 0.25).abs() < 1e-6);
        cal.marker_power = MarkerPower::High;
        assert!(cal.marker_brightness(&at(1.0)) > 10.0 * near);
    }
}
