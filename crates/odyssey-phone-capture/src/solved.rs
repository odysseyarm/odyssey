//! A calibration that came from a phone, checked before anyone relies on it.

use std::sync::Arc;

use image::RgbImage;
use nalgebra::Point3;
use odyssey_autocalib::phone::{self, MAX_DEPTH_M, MAX_ERROR_M, PhoneFit};
use odyssey_autocalib::placement::tracker_order;
use odyssey_common::ScreenCalibration;

use crate::code::{self, CodeError};
use crate::invite::rounded;
use crate::{MARKERS, Report};

/// How far from the picture a marker can be, in meters and in screen heights. Phones look for
/// markers a little closer than this.
const MAX_AWAY_M: f64 = 0.2;
const MAX_AWAY_H: f64 = 0.2;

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

/// A calibration from a phone.
#[derive(Debug, Clone)]
pub struct Solved {
    /// Width and height of the picture in meters.
    pub size_m: [f64; 2],
    /// In the order of [`PhoneFit::markers_m`].
    pub markers_m: [Point3<f64>; MARKERS],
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
    /// Returns [`Implausible`] when this is no calibration of a screen of `size_m`.
    pub fn check(
        size_m: [f64; 2],
        markers_m: [Point3<f64>; MARKERS],
        accuracy: Option<Accuracy>,
        photo: Option<(Arc<RgbImage>, Report)>,
    ) -> Result<Self, Implausible> {
        let [width, height] = size_m;
        let away = MAX_AWAY_M + MAX_AWAY_H * height;
        let near = |m: &Point3<f64>| {
            (-away..=width + away).contains(&m.x)
                && (-away..=height + away).contains(&m.y)
                // Rounding a code adds a little.
                && m.z.abs() <= 1.1 * MAX_DEPTH_M
        };
        let accurate = |a: Accuracy| {
            (0.0..=MAX_ERROR_M).contains(&a.error_m)
                && a.rms_px.is_finite()
                && a.spread_deg.is_finite()
        };
        if !markers_m.iter().all(near) || !accuracy.is_none_or(accurate) {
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
            accuracy,
            photo,
        })
    }

    /// The calibration in a code that was typed for a screen of `size_m`.
    ///
    /// # Errors
    ///
    /// Returns [`CodeError`] when the text is no code for this screen.
    pub fn from_code(size_m: [f64; 2], text: &str) -> Result<Self, CodeError> {
        // The phone knows the size as the QR code holds it.
        let markers = code::decode(rounded(size_m), text)?;
        Self::check(size_m, markers, None, None).map_err(|Implausible| CodeError::Mismatch)
    }

    /// The calibration to save.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        phone::calibration(self.size_m, &self.markers_m)
    }
}
