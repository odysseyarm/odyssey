use odyssey_protocol_macros::protocol_type;

/// Generated pyo3 and schema impls cannot name `VendorData::CAPACITY` from inside the type.
const VENDOR_DATA_CAPACITY: usize = 98;

/// A fixed-size vendor payload. Only the first `len` bytes of `data` are valid.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VendorData {
    /// Number of bytes of `data` in use. At most [`VendorData::CAPACITY`].
    pub len: u8,
    /// Payload, padded to [`VendorData::CAPACITY`].
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub data: [u8; VENDOR_DATA_CAPACITY],
}

impl VendorData {
    /// Maximum number of payload bytes a vendor message can carry.
    pub const CAPACITY: usize = VENDOR_DATA_CAPACITY;
}

/// Opaque vendor message in either direction. The vendor defines what each tag means.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Vendor {
    /// Vendor-defined message kind.
    pub tag: u8,
    /// Payload.
    pub data: VendorData,
}
