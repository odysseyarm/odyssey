//! A calibration that came from a phone, checked before anyone relies on it.

use std::sync::Arc;

use image::RgbImage;
use nalgebra::{Point3, Vector3};
use odyssey_autocalib::pattern::Picture;
use odyssey_autocalib::phone::{self, MAX_DEPTH_M, PhoneFit, max_error_m};
use odyssey_autocalib::placement::tracker_order;
use odyssey_common::{ScreenCalibration, ScreenSurface};

use crate::code::{self, CodeError};
use crate::invite::rounded;
use crate::{MARKERS, Report};

/// How far from the picture a marker can be, in meters and in screen heights. Phones look for
/// markers a little closer than this.
const MAX_AWAY_M: f64 = 0.2;
const MAX_AWAY_H: f64 = 0.2;
/// How far a projected picture can be from a flat rectangle of its size, in screen heights. The
/// solver expects it to be much closer.
const MAX_CROOKED_H: f64 = 0.25;

/// How well the photos fixed the markers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accuracy {
    /// Expected error of the least certain marker, in meters.
    pub error_m: f64,
    /// Typical distance between the photos and the fit, in pixels.
    pub rms_px: f64,
    /// Angle between the outer two photos, seen from the screen, in degrees.
    pub spread_deg: f64,
}

/// The picture that a result has to be for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    /// See [`Screen::size_m`](crate::Screen::size_m).
    pub size_m: [f64; 2],
    pub picture: Picture,
}

/// A calibration from a phone.
#[derive(Debug, Clone)]
pub struct Solved {
    /// Width and height of the picture in meters.
    pub size_m: [f64; 2],
    /// In the order of [`PhoneFit::markers_m`].
    pub markers_m: [Point3<f64>; MARKERS],
    /// The measured shape of a projected picture. `None` for a flat one.
    pub surface: Option<ScreenSurface>,
    /// Which way is down in the frame of `markers_m`. Without it, the screen counts as upright.
    pub down: Option<Vector3<f64>>,
    /// Unknown when the calibration was typed in as a code.
    pub accuracy: Option<Accuracy>,
    /// The photo from the middle, with the picked lights in [`Report::lights`] in the order of
    /// `markers_m`. A code has none.
    pub photo: Option<(Arc<RgbImage>, Report)>,
}

/// A result that can't be a calibration of this screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("these markers don't fit the screen")]
pub struct Implausible;

impl Solved {
    pub(crate) fn new(fit: &PhoneFit, photo: (Arc<RgbImage>, Report)) -> Self {
        Self {
            size_m: fit.size_m,
            markers_m: fit.markers_m,
            surface: fit.surface.clone(),
            down: fit.down,
            accuracy: Some(Accuracy {
                error_m: fit.error_m,
                rms_px: fit.rms_px,
                spread_deg: fit.spread_deg,
            }),
            photo: Some(photo),
        }
    }

    /// Checks what a phone sent or a person typed. The markers may come in any order, and the
    /// photo's lights in the same one.
    ///
    /// # Errors
    ///
    /// Returns [`Implausible`] when this is no calibration of `target`.
    pub fn check(
        target: Target,
        markers_m: [Point3<f64>; MARKERS],
        surface: Option<ScreenSurface>,
        down: Option<Vector3<f64>>,
        accuracy: Option<Accuracy>,
        photo: Option<(Arc<RgbImage>, Report)>,
    ) -> Result<Self, Implausible> {
        let Target { size_m, picture } = target;
        let [width, height] = size_m;
        let away = MAX_AWAY_M + MAX_AWAY_H * height;
        let near = |m: &Point3<f64>| {
            (-away..=width + away).contains(&m.x)
                && (-away..=height + away).contains(&m.y)
                // Rounding a code adds a little.
                && m.z.abs() <= 1.1 * MAX_DEPTH_M
        };
        let accurate = |a: Accuracy| {
            (0.0..=max_error_m(picture)).contains(&a.error_m)
                && a.rms_px.is_finite()
                && a.spread_deg.is_finite()
        };
        let shaped = match (picture, &surface) {
            (Picture::Flat, None) => true,
            (Picture::Projected, Some(surface)) => is_about(size_m, surface),
            _ => false,
        };
        if !shaped
            || !markers_m.iter().all(near)
            || !down.as_ref().is_none_or(phone::can_be_down)
            || !accuracy.is_none_or(accurate)
        {
            return Err(Implausible);
        }
        let order = tracker_order(&markers_m.map(|m| m.xy())).map_err(|_error| Implausible)?;
        let photo = match photo {
            Some((image, mut report)) => {
                let lights: [[f64; 2]; MARKERS] =
                    report.lights.try_into().map_err(|_error| Implausible)?;
                report.lights = order.order.map(|i| lights[i]).into();
                Some((image, report))
            }
            None => None,
        };
        Ok(Self {
            size_m,
            markers_m: order.order.map(|i| markers_m[i]),
            surface,
            down,
            accuracy,
            photo,
        })
    }

    /// The calibration in a code that was typed for `target`. A code is too short for the shape of
    /// a projected picture, so there is none for one. It doesn't say how the screen leans either.
    ///
    /// # Errors
    ///
    /// Returns [`CodeError`] when the text is no code for this screen.
    pub fn from_code(target: Target, text: &str) -> Result<Self, CodeError> {
        // The phone knows the size as the QR code holds it.
        let markers = code::decode(rounded(target.size_m), text)?;
        Self::check(target, markers, None, None, None, None)
            .map_err(|Implausible| CodeError::Mismatch)
    }

    /// The calibration to save.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        let surface = self.surface.clone();
        phone::calibration(self.size_m, &self.markers_m, surface, self.down.as_ref())
    }
}

/// Whether `surface` is a usable shape and close to a flat rectangle of `size_m`.
fn is_about(size_m: [f64; 2], surface: &ScreenSurface) -> bool {
    let [width, height] = size_m;
    let last = |count: u32| f64::from(count.max(2) - 1);
    let (columns, rows) = (last(surface.columns), last(surface.rows));
    surface.validate().is_ok()
        && surface.positions_m.iter().enumerate().all(|(i, position)| {
            let i = i as u32;
            let (column, row) = (i % surface.columns, i / surface.columns);
            let flat = Point3::new(
                width * f64::from(column) / columns,
                height * f64::from(row) / rows,
                0.0,
            );
            (Point3::from(*position) - flat).norm() <= MAX_CROOKED_H * height
        })
}
