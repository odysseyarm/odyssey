use odyssey_protocol::v1::TransportMode;
use odyssey_usb::device::VmDevice;
use tracing::{info, warn};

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
