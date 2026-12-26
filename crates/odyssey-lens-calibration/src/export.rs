//! Calibration results and the JSON files Odyssey and OpenCV read.

use nalgebra::Vector2;
use serde_json::{Value, json};

use crate::{CalibrationError, Camera, Sensor, Target};

/// One camera's lens.
#[derive(Debug, Clone)]
pub struct MonoCalibration {
    pub sensor: Sensor,
    /// Row-major camera matrix in native image pixels.
    pub matrix: [f64; 9],
    /// In OpenCV's order: `k1, k2, p1, p2, k3`.
    pub distortion: [f64; 5],
    /// Typical distance in pixels between where the fit expects a point and where it was found.
    pub rms: f64,
    /// The same for each view.
    pub view_errors: Vec<f64>,
}

impl MonoCalibration {
    pub fn camera(&self) -> Camera {
        Camera {
            focal: Vector2::new(self.matrix[0], self.matrix[4]),
            center: Vector2::new(self.matrix[2], self.matrix[5]),
            distortion: self.distortion,
        }
    }

    /// Compatible with odyssey-common's calibration JSON importer and OpenCV.
    ///
    /// # Errors
    ///
    /// Returns an error if the values cannot be written as JSON.
    pub fn json(&self, scale: (f64, f64), target: &Target) -> Result<String, CalibrationError> {
        let mut matrix = self.matrix;
        let (width, height) = self.sensor.resolution();
        for x in &mut matrix[..3] {
            *x *= scale.0;
        }
        for y in &mut matrix[3..6] {
            *y *= scale.1;
        }
        Ok(serde_json::to_string_pretty(&json!({
            "camera_matrix": matrix_json(3, 3, &matrix),
            "dist_coeffs": matrix_json(1, 5, &self.distortion),
            "rms_error": self.rms,
            "error_units": "native image pixels",
            "per_view_errors": self.view_errors,
            "num_captures": self.view_errors.len(),
            "image_width": width,
            "image_height": height,
            "method": target.pattern.label(),
            "pitch_mm": target.pitch_mm,
            "version": 1
        }))?)
    }
}

/// How a tracker's near-field PAJ7025 sits relative to its wide-field one.
///
/// A point `p` in front of the wide-field camera is at `rotation * p + translation` in front of
/// the near-field camera.
#[derive(Debug, Clone)]
pub struct StereoCalibration {
    /// Row-major rotation matrix.
    pub rotation: [f64; 9],
    /// In meters.
    pub translation: [f64; 3],
    /// Typical distance in pixels between where the fit expects a point and where it was found.
    pub rms: f64,
    pub captures: usize,
}

impl StereoCalibration {
    /// Compatible with odyssey-common's calibration JSON importer and OpenCV.
    ///
    /// # Errors
    ///
    /// Returns an error if the values cannot be written as JSON.
    pub fn json(&self, target: &Target) -> Result<String, CalibrationError> {
        Ok(serde_json::to_string_pretty(&json!({
            "r": matrix_json(3, 3, &self.rotation),
            "t": matrix_json(3, 1, &self.translation),
            "rms_error": self.rms,
            "error_units": "native image pixels",
            "translation_units": "metres",
            "num_captures": self.captures,
            "method": target.pattern.label(),
            "version": 1
        }))?)
    }
}

fn matrix_json(rows: usize, cols: usize, data: &[f64]) -> Value {
    json!({"type_id": "opencv-matrix", "rows": rows, "cols": cols, "dt": "d", "data": data})
}
