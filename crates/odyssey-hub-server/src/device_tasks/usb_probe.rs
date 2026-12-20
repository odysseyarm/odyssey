use odyssey_protocol::v1::TransportMode;
use odyssey_usb::device::VmDevice;
use tracing::{info, warn};

/// Parses a six-byte UUID from a USB serial, allowing colon or dash separators.
/// Missing, malformed, or non-twelve-hex-digit serials have no usable UUID.
pub(super) fn uuid_from_usb_serial(serial: Option<&str>) -> Option<[u8; 6]> {
    let serial = serial?;
    let mut digits = serial.bytes().filter(|byte| !matches!(byte, b':' | b'-'));
    let mut uuid = [0; 6];
    for byte in &mut uuid {
        let high = char::from(digits.next()?).to_digit(16)? as u8;
        let low = char::from(digits.next()?).to_digit(16)? as u8;
        *byte = high << 4 | low;
    }
    digits.next().is_none().then_some(uuid)
}

/// Reads which transport the unit streams its events over.
pub(super) async fn read_transport_mode(vm_device: &VmDevice, uuid: [u8; 6]) -> TransportMode {
    match vm_device.get_transport_mode().await {
        Ok(mode) => {
            info!("Device {uuid:02x?} is in {mode:?} mode");
            mode
        }
        Err(e) => {
            warn!("Failed to read transport mode from device {uuid:02x?}: {e}");
            // An unreadable mode is treated as USB.
            TransportMode::Usb
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serial_with_and_without_separators_gives_the_same_uuid() {
        let expected = Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(uuid_from_usb_serial(Some("AABBCCDDEEFF")), expected);
        assert_eq!(uuid_from_usb_serial(Some("aa:bb:cc:dd:ee:ff")), expected);
        assert_eq!(uuid_from_usb_serial(Some("aa-bb-cc-dd-ee-ff")), expected);
    }

    #[test]
    fn serial_that_is_not_twelve_hex_digits_is_rejected() {
        assert_eq!(uuid_from_usb_serial(None), None);
        assert_eq!(uuid_from_usb_serial(Some("AABBCCDDEE")), None);
        assert_eq!(uuid_from_usb_serial(Some("AABBCCDDEEFF00")), None);
        assert_eq!(uuid_from_usb_serial(Some("not a serial")), None);
        assert_eq!(uuid_from_usb_serial(Some("zzAABBCCDDEEFF")), None);
        assert_eq!(uuid_from_usb_serial(Some("AABB CCDDEEFF")), None);
    }
}
