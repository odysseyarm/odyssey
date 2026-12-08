use odyssey_protocol_macros::protocol_type;

/// The transport mode firmware keeps on flash. The wire counterpart is
/// [`crate::v1::TransportMode`].
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TransportMode {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(0))]
    Usb = 0,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(1))]
    Ble = 1,
}
