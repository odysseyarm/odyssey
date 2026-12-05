//! Types of the two-sensor PAJ7025 units, which report near-field and wide-field markers
//! together, and the sensor mode legacy firmware keeps in RAM. Current firmware reports
//! [`MarkersReport`] instead.

use nalgebra::Point2;
use odyssey_protocol_macros::protocol_type;

use crate::MarkersReport;

/// Since: Odyssey Desktop 0.7.5.
#[protocol_type]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(0))]
    Object,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(1))]
    Image,
}

/// Markers of the near-field and the wide-field sensor.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombinedMarkersReport {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "schema", postcard_type = "[[u16; 2]; 16]")]
    pub nf_points: [Point2<u16>; 16],
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "schema", postcard_type = "[[u16; 2]; 16]")]
    pub wf_points: [Point2<u16>; 16],
}

impl From<MarkersReport> for CombinedMarkersReport {
    fn from(t: MarkersReport) -> Self {
        Self {
            nf_points: t.points,
            wf_points: Default::default(),
        }
    }
}

impl CombinedMarkersReport {
    /// Report units per native sensor pixel: the PAJ7025 spreads 98 px over 0..=4094. The hub
    /// passes it to the calibration estimator. Legacy units get no marker hints.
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
