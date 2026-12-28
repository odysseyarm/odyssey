//! Hub-to-device marker hint, carried in [`crate::v1::Request::MarkerHint`].
//!
//! The hub builds a hint from the spots it matched to the marker pattern
//! (`crates/odyssey-hub-server/src/device_tasks/marker_hint_sender.rs`) and sends it as a one-way
//! request. The tracker firmware checks it with [`MarkerHint::validate`] in
//! `firmware/atslite-common/src/object_mode.rs` and uses it to restrict its exposure controller to
//! real markers, so a malformed hint is dropped and never half-applied.
//!
//! Since: Unreleased.

use core::time::Duration;

use odyssey_protocol_macros::protocol_type;

/// [`MarkerHint::brightness`] for markers `relative` times as bright as a low-power marker at
/// 1 m. A non-finite or negative value is unknown (zero), and a huge one saturates.
///
/// Since: Unreleased.
pub fn brightness_units(relative: f32) -> u32 {
    let units = relative * BRIGHTNESS_UNIT as f32;
    if units.is_finite() && units > 0.0 {
        units as u32
    } else {
        0
    }
}

/// Maximum number of points in a [`MarkerHint`].
///
/// Since: Unreleased.
pub const MAX_POINTS: usize = 6;

/// Fewest points worth sending. Fewer matched markers than a pose solve needs are not worth
/// steering exposure by.
///
/// Since: Unreleased.
pub const MIN_POINTS: usize = 4;

/// Shortest time between two hints. The tracker only needs a hint to be fresher than its own expiry
/// of about 300 ms, and every hint costs a packet on a link that also carries the sensor streams.
///
/// Since: Unreleased.
pub const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Positions of the spots the hub matched to the marker pattern, in sensor-report units of 1/64
/// native pixel.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MarkerHint {
    /// Entries past `len` are zero.
    pub points: [[u16; 2]; MAX_POINTS],
    pub len: u8,
    /// How bright the matched markers should look at the same exposure, in units of
    /// 1/[`BRIGHTNESS_UNIT`] of a low-power marker one meter away. It comes from the screen's
    /// marker power and the distance to the markers, so a jump from one screen to another tells
    /// the controller how far to move exposure at once. Zero means unknown.
    pub brightness: u32,
}

/// One unit of [`MarkerHint::brightness`] is 1 / this much of a low-power marker at 1 m.
///
/// Since: Unreleased.
pub const BRIGHTNESS_UNIT: u32 = 1 << 16;

/// An error returned by [`MarkerHint::validate`] for a hint that [`MarkerHint::new`] could not
/// have built.
///
/// Every variant rejects the packet, and none is fatal to the link.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MarkerHintError {
    /// `len` exceeds [`MAX_POINTS`].
    Count,
    /// A point past `len` is not zero.
    Padding,
}

impl core::fmt::Display for MarkerHintError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Count => "marker hint has too many points",
            Self::Padding => "marker hint padding is not zero",
        })
    }
}

impl core::error::Error for MarkerHintError {}

impl MarkerHint {
    /// Creates a hint from `points`, keeping only the first [`MAX_POINTS`] points, with the
    /// expected `brightness` of the markers (zero when unknown).
    ///
    /// Since: Unreleased.
    pub fn new(points: &[[u16; 2]], brightness: u32) -> Self {
        let len = points.len().min(MAX_POINTS);
        let mut hint = Self {
            points: [[0; 2]; MAX_POINTS],
            len: len as u8,
            brightness,
        };
        hint.points[..len].copy_from_slice(&points[..len]);
        hint
    }

    /// Returns the points in use, without the zero padding.
    ///
    /// Since: Unreleased.
    pub fn points(&self) -> &[[u16; 2]] {
        &self.points[..usize::from(self.len).min(MAX_POINTS)]
    }

    /// Checks that the hint is one that [`MarkerHint::new`] could have built.
    ///
    /// # Errors
    ///
    /// Returns [`MarkerHintError::Count`] if `len` is greater than [`MAX_POINTS`], or
    /// [`MarkerHintError::Padding`] if a point past `len` is not zero.
    ///
    /// Since: Unreleased.
    pub fn validate(&self) -> Result<(), MarkerHintError> {
        let len = usize::from(self.len);
        if len > MAX_POINTS {
            return Err(MarkerHintError::Count);
        }
        if self.points[len..].iter().any(|point| *point != [0, 0]) {
            return Err(MarkerHintError::Padding);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_POINTS, MarkerHint, MarkerHintError};

    #[test]
    fn new_keeps_points_and_validates_every_length() {
        let all: [[u16; 2]; MAX_POINTS] =
            core::array::from_fn(|i| [i as u16 * 999 + 1, 20480 - i as u16]);
        for n in 0..=MAX_POINTS {
            let hint = MarkerHint::new(&all[..n], 7);
            assert_eq!(hint.points(), &all[..n], "{n}");
            assert_eq!(hint.validate(), Ok(()), "{n}");
        }
    }

    #[test]
    fn new_truncates_to_max_points() {
        let many = [[7, 8]; MAX_POINTS + 3];
        assert_eq!(MarkerHint::new(&many, 0).points().len(), MAX_POINTS);
    }

    #[test]
    fn validate_rejects_count_over_max() {
        let mut hint = MarkerHint::new(&[], 0);
        hint.len = MAX_POINTS as u8 + 1;
        assert_eq!(hint.validate(), Err(MarkerHintError::Count));
        hint.len = u8::MAX;
        assert_eq!(hint.validate(), Err(MarkerHintError::Count));
    }

    #[test]
    fn validate_rejects_nonzero_padding() {
        for count in 0..MAX_POINTS {
            let mut hint = MarkerHint::new(&[[5, 6]; MAX_POINTS][..count], 0);
            hint.points[MAX_POINTS - 1] = [0, 1];
            assert_eq!(hint.validate(), Err(MarkerHintError::Padding), "{count}");
        }
    }
}
