use nusb::DeviceInfo;

use super::hex_address::HexAddress;
use super::mux_device::MuxDevice;
use super::session::Session;
use super::vm_device::VmDevice;
use crate::{Error, Result};

/// A route to a tracker. Its advertised radio address can differ from its hardware UUID.
#[derive(Clone, Debug)]
pub enum VmConnectionInfo {
    DirectUsb(DeviceInfo),
    #[cfg(target_os = "linux")]
    Bluetooth([u8; 6]),
    ViaMux {
        mux: MuxDevice,
        device_addr: [u8; 6],
    },
}

impl VmConnectionInfo {
    /// Opens a control session without changing subscriptions.
    ///
    /// # Errors
    /// Returns an error if the link or handshake fails, or if the peer reports a hardware UUID
    /// other than `expected`. Pass `None` when discovering the peer for the first time.
    pub async fn open(self, expected: Option<[u8; 6]>) -> Result<Session> {
        let session = match self {
            Self::DirectUsb(info) => VmDevice::open_usb(info).await?,
            Self::ViaMux { mux, device_addr } => VmDevice::open_via_mux(mux, device_addr).await?,
            #[cfg(target_os = "linux")]
            Self::Bluetooth(address) => VmDevice::connect_via_l2cap(address).await?,
        };
        if let (
            Some(uuid),
            Session::Ready { hello, .. }
            | Session::UpdateOnly { hello, .. }
            | Session::DfuOnly { hello }
            | Session::DongleUpdateRequired { hello },
        ) = (expected, &session)
            && hello.serial != uuid
        {
            return Err(Error::InvalidArgument("route reached a different tracker"));
        }
        Ok(session)
    }

    /// Opens a tracking session and clears stale USB and dongle subscriptions.
    ///
    /// # Errors
    /// Returns the underlying USB, mux, or transport error.
    pub async fn connect(self) -> Result<Session> {
        match self {
            Self::DirectUsb(info) => VmDevice::connect_usb(info).await,
            Self::ViaMux { mux, device_addr } => VmDevice::connect_via_mux(mux, device_addr).await,
            #[cfg(target_os = "linux")]
            Self::Bluetooth(address) => VmDevice::connect_via_l2cap(address).await,
        }
    }

    /// Returns a display name: `Vision Module VID:PID` for a direct connection, or the device
    /// address for a Bluetooth or dongle route.
    pub fn display_string(&self) -> String {
        match self {
            Self::DirectUsb(info) => {
                format!(
                    "Vision Module {:04X}:{:04X}",
                    info.vendor_id(),
                    info.product_id()
                )
            }
            #[cfg(target_os = "linux")]
            Self::Bluetooth(address) => format!("VM via Bluetooth {:#}", HexAddress(*address)),
            Self::ViaMux { device_addr, .. } => {
                format!("VM via Mux {:#}", HexAddress(*device_addr))
            }
        }
    }
}
