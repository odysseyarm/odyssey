//! Sensor reports that a tracker streams on the data channel: markers, IMU, impact, and battery.
//!
//! The crate root re-exports these types, and [`crate::v1::UnitMsg`] carries them with one-byte
//! tags.

use nalgebra::{Point2, Vector3};
use odyssey_protocol_macros::protocol_type;

use crate::v1::{AccelConfig, GyroConfig};

/// Marker positions from the tracking sensor, one slot per marker, with empty slots at the origin.
///
/// Positions are on the sensor's report grid, at [`Self::UNITS_PER_PX`] units per native pixel.
///
/// Since: Odyssey Desktop 0.7.5.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkersReport {
    #[postcard_type = "[[u16; 2]; 16]"]
    pub points: [Point2<u16>; 16],
}

impl MarkersReport {
    /// Number of report units per native sensor pixel.
    ///
    /// The PAG7665QN reports in units of 1/64 px. The hub passes this value to the calibration
    /// estimator, and marker hints use the same grid.
    ///
    /// Since: Unreleased.
    pub const UNITS_PER_PX: f64 = 64.0;
}

/// Marker positions without the empty slots of a [`MarkersReport`].
///
/// Bit `i` of `mask` is set when slot `i` holds a marker. `points` lists the occupied
/// slots in ascending slot order, so its length equals the number of set bits.
///
/// The [crate documentation](crate) links the report streaming design.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparseMarkersReport {
    /// Bitmask of occupied marker slots, with slots indexed from zero.
    pub mask: u16,
    /// Points from the occupied slots, in ascending order of their original slot index.
    #[postcard_type = "crate::List<[u16; 2], 16>"]
    pub points: crate::List<Point2<u16>, 16>,
}

/// An error returned when a [`SparseMarkersReport`] has a different number of points than set
/// mask bits.
///
/// Its points cannot be assigned to slots, so the report is discarded.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SparseMarkersError;

impl core::fmt::Display for SparseMarkersError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("marker occupancy mask and point count disagree")
    }
}

impl core::error::Error for SparseMarkersError {}

impl From<MarkersReport> for SparseMarkersReport {
    fn from(report: MarkersReport) -> Self {
        let occupied = |point: &Point2<u16>| *point != Point2::origin();
        let mut mask = 0;
        for (slot, point) in report.points.iter().enumerate() {
            if occupied(point) {
                mask |= 1 << slot;
            }
        }
        let points: heapless::Vec<_, 16> = report.points.into_iter().filter(occupied).collect();
        Self {
            mask,
            points: points.into(),
        }
    }
}

impl TryFrom<SparseMarkersReport> for MarkersReport {
    type Error = SparseMarkersError;

    /// Puts each point back in its slot and leaves the other slots at the origin.
    fn try_from(sparse: SparseMarkersReport) -> Result<Self, Self::Error> {
        if sparse.mask.count_ones() as usize != sparse.points.len() {
            return Err(SparseMarkersError);
        }
        let mut points = [Point2::origin(); 16];
        let occupied_slots = (0..16).filter(|slot| sparse.mask & (1 << slot) != 0);
        for (slot, point) in occupied_slots.zip(sparse.points.iter()) {
            points[slot] = *point;
        }
        Ok(Self { points })
    }
}

/// A detection before the host matches it to a marker.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotFeature {
    /// Horizontal centroid in 1/64 px.
    pub x: u16,
    /// Vertical centroid in 1/64 px.
    pub y: u16,
    /// Number of native pixels in the detection.
    pub area: u32,
    /// Mean pixel intensity.
    pub avg: u8,
    /// Whether the sensor classified the detection as round.
    pub is_circle: bool,
}

/// The detections and sensor settings for one object mode frame.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotsReport {
    /// Exposure in units of 100 µs, without the LED flag.
    pub exposure: u8,
    /// Analog gain register value.
    pub gain: u8,
    /// Detections in sensor order. An empty list means no spots were visible.
    pub spots: crate::List<SpotFeature, 16>,
}

/// IMU reports of one stream in measurement order.
///
/// Each report keeps its own timestamp and values. A batch holds at most eight reports,
/// which keeps a full batch within one PDU of the BLE data channel.
///
/// The [crate documentation](crate) links the report streaming design.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Debug)]
pub struct ImuBatch {
    /// Reports in measurement-time order.
    pub reports: crate::List<ImuReport, 8>,
}

/// Motion since the previous report: mean acceleration (m/s²) and mean rotation rate (rad/s)
/// over `duration_us`, ending at `timestamp`.
///
/// Both times are in microseconds, and `timestamp` wraps.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ImuReport {
    pub timestamp: u32,
    #[postcard_type = "[f32; 3]"]
    pub accel: Vector3<f32>,
    #[postcard_type = "[f32; 3]"]
    pub gyro: Vector3<f32>,
    pub duration_us: u32,
}

/// An impact the device detected at `timestamp`.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactReport {
    pub timestamp: u32,
}

/// Battery charge, in percent, and whether the battery is charging.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BatteryReport {
    pub percent: u8,
    pub charging: bool,
}

impl ImuReport {
    /// Returns the acceleration with the bias and scale from `accel_config` removed.
    ///
    /// Since: Odyssey Desktop 0.6.0.
    pub fn corrected_accel(&self, accel_config: &AccelConfig) -> Vector3<f32> {
        Vector3::new(
            (self.accel.x - accel_config.bias[0]) / accel_config.scale[0],
            (self.accel.y - accel_config.bias[1]) / accel_config.scale[1],
            (self.accel.z - accel_config.bias[2]) / accel_config.scale[2],
        )
    }

    /// Returns the rotation rate with the bias from `gyro_config` removed.
    ///
    /// Since: Odyssey Desktop 0.6.0.
    pub fn corrected_gyro(&self, gyro_config: &GyroConfig) -> Vector3<f32> {
        Vector3::new(
            self.gyro.x - gyro_config.bias[0],
            self.gyro.y - gyro_config.bias[1],
            self.gyro.z - gyro_config.bias[2],
        )
    }
}

#[cfg(feature = "pyo3")]
#[pyo3::pymethods]
impl ImuReport {
    #[getter]
    fn timestamp(&self) -> u32 {
        self.timestamp
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::{Point2, Vector3};

    use super::{ImuReport, MarkersReport, SparseMarkersError, SparseMarkersReport};
    use crate::List;
    use crate::v1::UnitMsg;

    fn imu_report(timestamp: u32) -> ImuReport {
        ImuReport {
            timestamp,
            accel: Vector3::new(-0.0, f32::from_bits(0x7fc0_1234), 1.0),
            gyro: Vector3::new(2.0, 3.0, 4.0),
            duration_us: 1_000,
        }
    }

    #[test]
    fn sparse_marker_conversion_preserves_slots_and_rejects_wrong_count() {
        let report = MarkersReport {
            points: core::array::from_fn(|slot| {
                if slot == 2 || slot == 14 {
                    Point2::new(100 + slot as u16, slot as u16)
                } else {
                    Point2::origin()
                }
            }),
        };
        let sparse = SparseMarkersReport::from(report);
        assert_eq!(sparse.mask, (1 << 2) | (1 << 14));
        assert_eq!(sparse.points.len(), 2);
        assert_eq!(MarkersReport::try_from(sparse), Ok(report));
        assert_eq!(
            MarkersReport::try_from(SparseMarkersReport {
                mask: 1,
                points: List::default()
            }),
            Err(SparseMarkersError)
        );
        let unmasked = heapless::Vec::from_slice(&[Point2::new(1, 2)]).expect("fits");
        assert_eq!(
            MarkersReport::try_from(SparseMarkersReport {
                mask: 0,
                points: unmasked.into()
            }),
            Err(SparseMarkersError)
        );
    }

    #[test]
    fn a_full_marker_report_survives_the_sparse_form() {
        let report = MarkersReport {
            points: core::array::from_fn(|slot| Point2::new(slot as u16 + 1, u16::MAX)),
        };
        let sparse = SparseMarkersReport::from(report);
        assert_eq!(sparse.mask, u16::MAX);
        assert_eq!(MarkersReport::try_from(sparse), Ok(report));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn the_chosen_marker_form_is_never_longer_than_the_dense_form() {
        for occupied in 0..=16 {
            // The highest slots give the longest mask.
            let report = MarkersReport {
                points: core::array::from_fn(|slot| {
                    if slot >= 16 - occupied {
                        Point2::new(u16::MAX, u16::MAX)
                    } else {
                        Point2::origin()
                    }
                }),
            };
            let dense = postcard::to_stdvec(&UnitMsg::MarkersReport(report)).expect("encodes");
            let chosen = UnitMsg::from(report);
            let encoded = postcard::to_stdvec(&chosen).expect("encodes");
            assert!(encoded.len() <= dense.len(), "{occupied} occupied");
            assert_eq!(
                matches!(chosen, UnitMsg::SparseMarkersReport(_)),
                occupied <= 14,
                "{occupied} occupied"
            );
        }
    }

    #[test]
    fn queued_imu_reports_join_in_order_up_to_one_full_batch() {
        let mut joined = UnitMsg::ImuReport(imu_report(0));
        for timestamp in 1..8 {
            joined = joined
                .join_imu(&UnitMsg::ImuReport(imu_report(timestamp)))
                .expect("eight reports share a batch");
        }
        let UnitMsg::ImuBatch(batch) = &joined else {
            panic!("joined reports form a batch");
        };
        let timestamps: heapless::Vec<u32, 8> = batch
            .reports
            .iter()
            .map(|report| report.timestamp)
            .collect();
        assert_eq!(timestamps, [0, 1, 2, 3, 4, 5, 6, 7]);

        assert!(
            joined
                .join_imu(&UnitMsg::ImuReport(imu_report(8)))
                .is_none(),
            "ninth"
        );
        let battery = UnitMsg::BatteryReport(super::BatteryReport {
            percent: 50,
            charging: false,
        });
        let imu = UnitMsg::ImuReport(imu_report(0));
        assert!(imu.join_imu(&battery).is_none(), "not IMU");
        assert!(battery.join_imu(&imu).is_none(), "not IMU");
    }

    #[cfg(all(feature = "serde", any(feature = "std", not(feature = "device"))))]
    #[test]
    fn postcard_roundtrip_preserves_report_float_bits() {
        let report = ImuReport {
            timestamp: 0xdead_beef,
            accel: Vector3::new(f32::from_bits(0x7fc0_1234), -0.0, f32::from_bits(1)),
            gyro: Vector3::new(f32::from_bits(0xffc0_5678), 3.0, 4.0),
            duration_us: u32::MAX,
        };
        let batch = super::ImuBatch {
            reports: heapless::Vec::from_slice(&[report])
                .expect("one report fits")
                .into(),
        };
        let bytes = postcard::to_stdvec(&UnitMsg::ImuBatch(batch)).expect("serialize message");
        let decoded: UnitMsg = postcard::from_bytes(&bytes).expect("deserialize message");
        let UnitMsg::ImuBatch(decoded) = decoded else {
            panic!("batch variant preserved");
        };
        let report = decoded.reports.first().expect("batch has report");
        assert_eq!(report.timestamp, 0xdead_beef);
        assert_eq!(report.accel.x.to_bits(), 0x7fc0_1234);
        assert_eq!(report.accel.y.to_bits(), 0x8000_0000);
        assert_eq!(report.accel.z.to_bits(), 1);
        assert_eq!(report.gyro.x.to_bits(), 0xffc0_5678);
        assert_eq!(report.duration_us, u32::MAX);
    }

    #[cfg(all(feature = "serde", any(feature = "std", not(feature = "device"))))]
    #[test]
    fn batch_roundtrips_max_durations_and_rejects_a_ninth_report() {
        let report = ImuReport {
            duration_us: u32::MAX,
            ..imu_report(u32::MAX)
        };
        let mut reports = heapless::Vec::new();
        for n in 0..8 {
            reports
                .push(ImuReport {
                    timestamp: report.timestamp.wrapping_sub(n),
                    ..report
                })
                .expect("eight reports fit");
        }
        let message = UnitMsg::ImuBatch(super::ImuBatch {
            reports: reports.into(),
        });
        let encoded = postcard::to_stdvec(&message).expect("batch encodes");
        let decoded: UnitMsg = postcard::from_bytes(&encoded).expect("batch decodes independently");
        assert_eq!(
            postcard::to_stdvec(&decoded).expect("batch reencodes"),
            encoded
        );
        let UnitMsg::ImuBatch(decoded) = decoded else {
            panic!("batch variant preserved");
        };
        for (n, decoded) in decoded.reports.iter().enumerate() {
            assert_eq!(decoded.duration_us, u32::MAX);
            assert_eq!(
                decoded.timestamp,
                u32::MAX.wrapping_sub(u32::try_from(n).expect("eight reports"))
            );
        }
        let mut overfull = postcard::to_stdvec(&9u8).expect("report count encodes");
        for _ in 0..9 {
            overfull.extend(postcard::to_stdvec(&report).expect("report encodes"));
        }
        postcard::from_bytes::<super::ImuBatch>(&overfull)
            .expect_err("nine reports exceed the bound");
    }
}
