//! Types for the two-sensor PAJ7025 units, which report near-field and wide-field markers
//! together, and for the sensor mode that legacy firmware keeps in RAM.
//!
//! Trackers with one sensor report [`MarkersReport`] instead.
//!
//! Since: Odyssey Desktop 0.7.5.

use nalgebra::Point2;
use odyssey_protocol_macros::protocol_type;

use crate::MarkersReport;

/// Sensor mode that legacy firmware keeps in RAM.
///
/// The `Object` and `Image` variants date from Odyssey Desktop 0.6.0.
///
/// Since: Odyssey Desktop 0.7.5.
#[protocol_type]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    #[cfg_attr(feature = "minicbor", n(0))]
    Object,
    #[cfg_attr(feature = "minicbor", n(1))]
    Image,
}

/// Markers from the near-field and wide-field sensors.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(from_py_object))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombinedMarkersReport {
    /// The middle of the near-field exposure, on the clock of
    /// [`ImuReport::timestamp`](crate::ImuReport::timestamp). Both exposures start together.
    pub timestamp: u32,
    #[postcard_type = "[[u16; 2]; 16]"]
    pub nf_points: [Point2<u16>; 16],
    #[postcard_type = "[[u16; 2]; 16]"]
    pub wf_points: [Point2<u16>; 16],
}

impl From<MarkersReport> for CombinedMarkersReport {
    fn from(t: MarkersReport) -> Self {
        Self {
            timestamp: t.timestamp,
            nf_points: t.points,
            wf_points: Default::default(),
        }
    }
}

impl CombinedMarkersReport {
    /// Number of report units per native sensor pixel.
    ///
    /// The PAJ7025 spreads 98 px over 0 to 4094. The hub passes this value to the calibration
    /// estimator. Legacy units get no marker hints.
    ///
    /// Since: Unreleased.
    pub const UNITS_PER_PX: f64 = 4094.0 / 97.0;
}

#[cfg(feature = "pyo3")]
#[pyo3::pymethods]
impl CombinedMarkersReport {
    #[getter]
    fn nf_points(&self) -> [[u16; 2]; 16] {
        self.nf_points.map(|p| [p.x, p.y])
    }
    #[getter]
    fn wf_points(&self) -> [[u16; 2]; 16] {
        self.wf_points.map(|p| [p.x, p.y])
    }
}
