//! USB DFU 1.1 class codes, descriptor attributes, states, statuses and requests.
//!
//! Values come from the DFU 1.1 specification at
//! <https://www.usb.org/sites/default/files/DFU_1.1.pdf>.

/// Application-specific interface class used by DFU.
pub(crate) const USB_CLASS_APPN_SPEC: u8 = 0xFE;
/// DFU subclass of the application-specific class.
pub(crate) const APPN_SPEC_SUBCLASS_DFU: u8 = 0x01;
#[cfg_attr(
    not(feature = "dfu"),
    expect(
        unused,
        reason = "only the DFU-mode interface uses this protocol value"
    )
)]
/// Interface protocol for DFU mode.
pub(crate) const DFU_PROTOCOL_DFU: u8 = 0x02;
#[cfg_attr(
    not(feature = "application"),
    expect(unused, reason = "only the runtime interface uses this protocol value")
)]
/// Interface protocol for runtime mode.
pub(crate) const DFU_PROTOCOL_RT: u8 = 0x01;
/// Descriptor type of the DFU functional descriptor.
pub(crate) const DESC_DFU_FUNCTIONAL: u8 = 0x21;

macro_rules! define_dfu_attributes {
    ($macro:path) => {
        $macro! {
            /// Attributes supported by the DFU controller.
            pub struct DfuAttributes: u8 {
                /// Device detaches and reattaches on its own after `DFU_DETACH`
                /// instead of waiting for the host to issue a USB reset.
                const WILL_DETACH = 0b0000_1000;
                /// Device can communicate during manifestation phase.
                const MANIFESTATION_TOLERANT = 0b0000_0100;
                /// Capable of upload.
                const CAN_UPLOAD = 0b0000_0010;
                /// Capable of download.
                const CAN_DOWNLOAD = 0b0000_0001;
            }
        }
    };
}

#[cfg(feature = "defmt")]
define_dfu_attributes!(defmt::bitflags);

#[cfg(not(feature = "defmt"))]
define_dfu_attributes!(bitflags::bitflags);

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
#[expect(
    unused,
    reason = "DFU states mirror the protocol beyond states emitted by this handler."
)]
/// State the device enters right after sending a `DFU_GETSTATUS` or `DFU_GETSTATE` response.
pub(crate) enum State {
    /// Device is running its normal application.
    AppIdle = 0,
    /// Device is running its normal application, has received `DFU_DETACH`, and is waiting for
    /// a USB reset.
    AppDetach = 1,
    /// Device is operating in the DFU mode and is waiting for requests.
    DfuIdle = 2,
    /// Device has received a block and is waiting for the host to ask for the status with
    /// `DFU_GETSTATUS`.
    DlSync = 3,
    /// Device is programming a control-write block into its nonvolatile memories.
    DlBusy = 4,
    /// Device is processing a download operation. Expecting `DFU_DNLOAD` requests.
    Download = 5,
    /// Device has received the final block of firmware, or has completed manifestation, and is
    /// waiting for `DFU_GETSTATUS`.
    ManifestSync = 6,
    /// Device is in the manifestation phase.
    ///
    /// Not every device can answer `DFU_GETSTATUS` in this state.
    Manifest = 7,
    /// Device has programmed its memories and is waiting for a USB reset or a power on reset.
    ManifestWaitReset = 8,
    /// The device is processing an upload operation. Expecting `DFU_UPLOAD` requests.
    UploadIdle = 9,
    /// An error has occurred. Awaiting the `DFU_CLRSTATUS` request.
    Error = 10,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
/// Status resulting from the most recent request.
pub enum Status {
    /// No error.
    Ok = 0x00,
    /// File is not targeted for use by this device.
    ErrTarget = 0x01,
    /// File is for this device but fails a vendor-specific verification test.
    ErrFile = 0x02,
    /// Device is unable to write memory.
    ErrWrite = 0x03,
    /// Memory erase function failed.
    ErrErase = 0x04,
    /// Memory erase check failed.
    ErrCheckErased = 0x05,
    /// Program memory function failed.
    ErrProg = 0x06,
    /// Programmed memory failed verification.
    ErrVerify = 0x07,
    /// Cannot program memory because the received address is out of range.
    ErrAddress = 0x08,
    /// Received `DFU_DNLOAD` with `wLength` = 0, but the device does not have all of the data yet.
    ErrNotDone = 0x09,
    /// Device firmware is corrupt and cannot return to runtime (non-DFU) operation.
    ErrFirmware = 0x0A,
    /// `iString` indicates a vendor-specific error.
    ErrVendor = 0x0B,
    /// Device detected unexpected USB reset signaling.
    ErrUsbr = 0x0C,
    /// Device detected an unexpected power-on reset.
    ErrPor = 0x0D,
    /// Something went wrong, but the device does not know what.
    ErrUnknown = 0x0E,
    /// Device stalled an unexpected request.
    ErrStalledPkt = 0x0F,
}

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
/// DFU class requests.
pub(crate) enum Request {
    /// Host asks the device to generate a detach-attach sequence.
    Detach = 0,
    /// Carries one block of a download. A `DFU_DNLOAD` with `wLength` = 0 marks the end of the
    /// firmware image.
    Dnload = 1,
    /// Host asks the device for a block of its firmware.
    Upload = 2,
    /// Host asks for the device status, which also moves the device through sync states.
    GetStatus = 3,
    /// Clears an error status so the device leaves the error state.
    ClrStatus = 4,
    /// Host asks for the device state without changing it.
    GetState = 5,
    /// Host leaves the current transfer and returns the device to the `DFU_IDLE` state.
    Abort = 6,
}

impl TryFrom<u8> for Request {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Request::Detach),
            1 => Ok(Request::Dnload),
            2 => Ok(Request::Upload),
            3 => Ok(Request::GetStatus),
            4 => Ok(Request::ClrStatus),
            5 => Ok(Request::GetState),
            6 => Ok(Request::Abort),
            _ => Err(()),
        }
    }
}
