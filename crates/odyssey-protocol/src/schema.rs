//! Schemas and keys for the compact reports.
//!
//! `CompactReports` is the schema behind [`crate::DATA_SCHEMA_HASH`], and
//! `report_schema_fingerprint` gives the per-report fingerprints that [`crate::v1::Hello`]
//! carries in its extensions.

use postcard_schema::Schema;
use postcard_schema::key::Key;
use postcard_schema::schema::{DataModelType, NamedType};

use crate::v1::ReportKind;

#[cfg(feature = "serde")]
pub(crate) struct Bytes<const N: usize>;

#[cfg(feature = "serde")]
impl<const N: usize> Schema for Bytes<N> {
    const SCHEMA: &'static NamedType = &NamedType {
        name: "[u8; N]",
        ty: &DataModelType::ByteArray,
    };
}

pub(crate) struct CompactReports;

impl Schema for CompactReports {
    const SCHEMA: &'static NamedType = match crate::v1::UnitMsg::SCHEMA.ty {
        DataModelType::Enum(variants) => &NamedType {
            name: "UnitMsg",
            ty: &DataModelType::Enum(variants.split_at(ReportKind::ALL.len()).0),
        },
        _ => panic!("UnitMsg must retain its compact report prefix"),
    };
}

const fn fold(key: Key) -> [u8; 4] {
    let key = key.to_bytes();
    [
        key[0] ^ key[1],
        key[2] ^ key[3],
        key[4] ^ key[5],
        key[6] ^ key[7],
    ]
}

const fn fingerprint(kind: ReportKind) -> [u8; 4] {
    fold(match kind {
        ReportKind::Markers => Key::for_path::<crate::MarkersReport>("odyssey/report/markers"),
        ReportKind::SparseMarkers => {
            Key::for_path::<crate::SparseMarkersReport>("odyssey/report/sparse-markers")
        }
        ReportKind::Imu => Key::for_path::<crate::ImuReport>("odyssey/report/imu"),
        ReportKind::ImuBatch => Key::for_path::<crate::ImuBatch>("odyssey/report/imu-batch"),
        ReportKind::Impact => Key::for_path::<crate::ImpactReport>("odyssey/report/impact"),
        ReportKind::Battery => Key::for_path::<crate::BatteryReport>("odyssey/report/battery"),
        ReportKind::LegacyMarkers => {
            Key::for_path::<crate::legacy::CombinedMarkersReport>("odyssey/report/legacy-markers")
        }
    })
}

// Computed at compile time so building a Hello never rehashes the schemas.
const REPORT_FINGERPRINTS: [[u8; 4]; ReportKind::ALL.len()] = {
    let mut fingerprints = [[0; 4]; ReportKind::ALL.len()];
    let mut index = 0;
    while index < fingerprints.len() {
        fingerprints[index] = fingerprint(ReportKind::ALL[index]);
        index += 1;
    }
    fingerprints
};

pub(crate) const fn report_schema_fingerprint(kind: ReportKind) -> [u8; 4] {
    REPORT_FINGERPRINTS[kind as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_kind_is_the_tag_of_its_message() {
        let DataModelType::Enum(messages) = crate::v1::UnitMsg::SCHEMA.ty else {
            panic!("UnitMsg is an enum");
        };
        for (tag, kind) in ReportKind::ALL.into_iter().enumerate() {
            assert_eq!(kind as usize, tag);
            let message = match kind {
                ReportKind::Markers => "MarkersReport",
                ReportKind::SparseMarkers => "SparseMarkersReport",
                ReportKind::Imu => "ImuReport",
                ReportKind::ImuBatch => "ImuBatch",
                ReportKind::Impact => "ImpactReport",
                ReportKind::Battery => "BatteryReport",
                ReportKind::LegacyMarkers => "LegacyCombinedMarkersReport",
            };
            assert_eq!(messages[tag].name, message);
        }
    }
}
