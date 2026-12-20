//! Schemas and keys for the compact reports.
//!
//! `CompactReports` is the schema behind [`crate::DATA_SCHEMA_HASH`], and
//! `report_schema_fingerprint` gives the per-report fingerprints that [`crate::v1::Hello`]
//! carries in its extensions.

use postcard_schema::Schema;
use postcard_schema::schema::{DataModelType, NamedType};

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
            ty: &DataModelType::Enum(variants.split_at(7).0),
        },
        _ => panic!("UnitMsg must retain its compact report prefix"),
    };
}

const fn fold(key: postcard_schema::key::Key) -> [u8; 4] {
    let key = key.to_bytes();
    [
        key[0] ^ key[1],
        key[2] ^ key[3],
        key[4] ^ key[5],
        key[6] ^ key[7],
    ]
}

// Computed at compile time so building a Hello never rehashes the schemas.
const REPORT_FINGERPRINTS: [[u8; 4]; 7] = {
    use postcard_schema::key::Key;
    [
        fold(Key::for_path::<crate::MarkersReport>(
            "odyssey/report/markers",
        )),
        fold(Key::for_path::<crate::SparseMarkersReport>(
            "odyssey/report/sparse-markers",
        )),
        fold(Key::for_path::<crate::ImuReport>("odyssey/report/imu")),
        fold(Key::for_path::<crate::ImuBatch>("odyssey/report/imu-batch")),
        fold(Key::for_path::<crate::ImpactReport>(
            "odyssey/report/impact",
        )),
        fold(Key::for_path::<crate::BatteryReport>(
            "odyssey/report/battery",
        )),
        fold(Key::for_path::<crate::legacy::CombinedMarkersReport>(
            "odyssey/report/legacy-markers",
        )),
    ]
};

pub(crate) fn report_schema_fingerprint(tag: u8) -> Option<[u8; 4]> {
    REPORT_FINGERPRINTS.get(usize::from(tag)).copied()
}
