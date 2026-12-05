use odyssey_protocol_macros::protocol_type;

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Register {
    /// Since: Odyssey Desktop 0.6.0.
    pub port: Port,
    /// Since: Odyssey Desktop 0.6.0.
    pub bank: u8,
    /// Since: Odyssey Desktop 0.6.0.
    pub address: u8,
}

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WriteRegister {
    /// Since: Odyssey Desktop 0.6.0.
    pub port: Port,
    /// Since: Odyssey Desktop 0.6.0.
    pub bank: u8,
    /// Since: Odyssey Desktop 0.6.0.
    pub address: u8,
    /// Since: Odyssey Desktop 0.6.0.
    pub data: u8,
}

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[repr(C)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReadRegisterResponse {
    /// Since: Odyssey Desktop 0.6.0.
    pub bank: u8,
    /// Since: Odyssey Desktop 0.6.0.
    pub address: u8,
    /// Since: Odyssey Desktop 0.6.0.
    pub data: u8,
}

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// Since: Odyssey Desktop 0.6.0.
    Nf,
    /// Since: Odyssey Desktop 0.6.0.
    Wf,
}
