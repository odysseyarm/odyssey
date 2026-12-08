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
