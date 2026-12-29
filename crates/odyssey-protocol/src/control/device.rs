use odyssey_protocol_macros::protocol_type;

/// A setting that tracker firmware stored before it picked between USB and Bluetooth on its own. It
/// still reads the setting, to find the ones after it.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TransportMode {
    #[cfg_attr(feature = "minicbor", n(0))]
    Usb = 0,
    #[cfg_attr(feature = "minicbor", n(1))]
    Ble = 1,
}
