//! Calibrates the lenses of a tracker's cameras from pictures of a printed target.
//!
//! [`detect`] finds a chessboard or a circle grid in a picture. [`solve_mono`] fits one camera's
//! lens to several such views. [`solve_stereo`] finds how the two PAJ7025 of a tracker sit relative
//! to each other. Results follow OpenCV's camera model and file format.

use std::sync::atomic::AtomicBool;

mod camera;
mod chessboard;
mod circles;
mod export;
mod fit;
mod geometry;
mod picture;
mod sensor;
mod target;

pub use camera::Camera;
pub use export::{MonoCalibration, StereoCalibration};
pub use picture::{load_image, save_image, straighten};
pub use sensor::Sensor;
pub use target::{Pattern, Target};

/// Why a calibration step failed.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("image I/O failed")]
    Io(#[from] std::io::Error),
    #[error("image encoding failed")]
    Image(#[from] image::ImageError),
    #[error("image buffer does not match its dimensions")]
    InvalidImageBuffer,
    #[error("invalid calibration input: {0}")]
    InvalidInput(&'static str),
    #[error("no lens fits these pictures")]
    NoFit,
    #[error("calibration cancelled")]
    Cancelled,
    #[error("calibration JSON failed")]
    Json(#[from] serde_json::Error),
}

/// A complete target found in a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    /// Where each of [`Target::points`] is in the picture, in the same order. The center of the
    /// top-left pixel is `[0.0, 0.0]`.
    pub image: Vec<[f64; 2]>,
}

/// The target as both cameras of a PAJ7025 tracker saw it, while neither the target nor the tracker
/// moved.
#[derive(Clone, Debug, PartialEq)]
pub struct StereoView {
    pub wide: Observation,
    pub near: Observation,
}

/// Finds the target in a grayscale picture. `None` if it is not there or not complete.
///
/// # Errors
///
/// Returns an error if the target's dimensions or the picture's size make no sense.
pub fn detect(
    pixels: &[u8],
    resolution: (u16, u16),
    target: &Target,
) -> Result<Option<Observation>, CalibrationError> {
    target.validate()?;
    let picture = picture::Picture::new(pixels, resolution)?;
    let image = match target.pattern {
        Pattern::Chessboard => chessboard::find(&picture, target),
        Pattern::SymmetricCircles | Pattern::AsymmetricCircles => circles::find(&picture, target),
    };
    Ok(image.map(|image| Observation { image }))
}

/// Fits a camera's lens to at least three views of the target.
///
/// # Errors
///
/// Returns an error if the views do not fit the target, or if no lens explains them.
pub fn solve_mono(
    views: &[Observation],
    target: &Target,
    sensor: Sensor,
    cancel: &AtomicBool,
) -> Result<MonoCalibration, CalibrationError> {
    fit::mono(views, target, sensor, cancel)
}

/// Finds how the near-field PAJ7025 of a tracker sits relative to its wide-field one.
///
/// Both lenses stay as they are.
///
/// # Errors
///
/// Returns an error if the calibrations are of other sensors, if fewer than three views are given
/// or if they contradict each other.
pub fn solve_stereo(
    views: &[StereoView],
    target: &Target,
    wide: &MonoCalibration,
    near: &MonoCalibration,
    cancel: &AtomicBool,
) -> Result<StereoCalibration, CalibrationError> {
    fit::stereo(views, target, wide, near, cancel)
}
