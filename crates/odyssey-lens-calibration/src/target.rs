//! The printed target and where its features lie on it.

use crate::CalibrationError;

/// Most features a target may have, so that a typo cannot ask for millions.
const MOST_POINTS: u32 = 4096;

/// What is printed on the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Chessboard,
    SymmetricCircles,
    /// Every second row is shifted by half the distance between two circles of a row.
    AsymmetricCircles,
}

impl Pattern {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chessboard => "Chessboard",
            Self::SymmetricCircles => "Symmetric circles",
            Self::AsymmetricCircles => "Asymmetric circles",
        }
    }
}

/// A printed target. Rows and columns count the inner corners of a chessboard, or the circles.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub pattern: Pattern,
    pub rows: u16,
    pub cols: u16,
    /// Side of a square, or distance between neighboring circles, in millimeters. Neighbors in
    /// an asymmetric grid are diagonal.
    pub pitch_mm: f64,
    /// Diameter of the circles in millimeters. Unused for a chessboard.
    pub circle_mm: f64,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            pattern: Pattern::Chessboard,
            rows: 6,
            cols: 8,
            pitch_mm: 25.0,
            circle_mm: 20.0,
        }
    }
}

impl Target {
    /// Checks that a target like this can exist.
    ///
    /// # Errors
    ///
    /// Returns [`CalibrationError::InvalidInput`] with what is wrong.
    pub fn validate(&self) -> Result<(), CalibrationError> {
        let positive = |length: f64| length.is_finite() && length > 0.0;
        if self.rows < 2
            || self.cols < 2
            || u32::from(self.rows) * u32::from(self.cols) > MOST_POINTS
            || !positive(self.pitch_mm)
        {
            return Err(CalibrationError::InvalidInput(
                "positive target dimensions and pitch are required",
            ));
        }
        if self.pattern != Pattern::Chessboard
            && (!positive(self.circle_mm) || self.circle_mm >= self.pitch_mm)
        {
            return Err(CalibrationError::InvalidInput(
                "the circle diameter must be positive and smaller than the pitch",
            ));
        }
        Ok(())
    }

    /// Every corner or circle center on the target in meters, row by row, `x` along the columns
    /// and `y` along the rows.
    pub fn points(&self) -> Vec<[f64; 2]> {
        let pitch = self.pitch_mm / 1000.0;
        (0..self.rows)
            .flat_map(|row| (0..self.cols).map(move |col| (row, col)))
            .map(|(row, col)| {
                let (row, col) = (f64::from(row), f64::from(col));
                if self.pattern == Pattern::AsymmetricCircles {
                    let step = pitch / f64::sqrt(2.0);
                    [(2.0 * col + row % 2.0) * step, row * step]
                } else {
                    [col * pitch, row * pitch]
                }
            })
            .collect()
    }

    /// Radius of the circles in meters. `None` for a chessboard.
    pub(crate) fn circle_radius(&self) -> Option<f64> {
        (self.pattern != Pattern::Chessboard).then_some(self.circle_mm / 2000.0)
    }
}
