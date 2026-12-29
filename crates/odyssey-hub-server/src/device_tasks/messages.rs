//! The messages between the device tasks and the rest of the hub: commands for a unit's
//! handler or a dongle's hub manager, and the reports that keep the server's lists current.

use std::sync::Arc;

use nalgebra::{Point2, Translation3};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_hub_server_interface::DonglePairing;
use odyssey_protocol::Port;
use odyssey_protocol::v1::PairingError;
use odyssey_usb::Refusal;
use odyssey_usb::device::{MuxDevice, VmDevice};
use tokio::sync::{mpsc, oneshot, watch};

use super::transport_selection::TransportSelection;
use crate::device_list::Finder;

/// Answer channel of a request: the value, or why it failed.
pub(crate) type Reply<T> = oneshot::Sender<Result<T, TaskError>>;

/// Why a task didn't do what it was asked. The text goes to people, and clients tell the variants
/// apart, except for [`Self::Other`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TaskError {
    /// The unit has no link that carries the request.
    #[error("{0}")]
    NotConnected(String),
    #[error(
        "This tracker uses the shared exposure. Change it on Screens, or give the tracker a custom one."
    )]
    SharedExposure,
    #[error("{0}")]
    Other(String),
}

impl TaskError {
    pub(crate) fn not_connected(message: impl Into<String>) -> Self {
        Self::NotConnected(message.into())
    }
}

impl From<String> for TaskError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for TaskError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

impl From<odyssey_usb::Error> for TaskError {
    fn from(error: odyssey_usb::Error) -> Self {
        let message = error.to_string();
        match error {
            odyssey_usb::Error::Closed => Self::NotConnected(message),
            odyssey_usb::Error::Pairing(error) => Self::Other(pairing_failure(error).to_owned()),
            _ => Self::Other(message),
        }
    }
}

/// Answer channel of a dongle accessory request. The error stays typed so callers can tell a
/// passing failure from one that retrying cannot fix.
pub(crate) type AccessoryReply<T> = oneshot::Sender<odyssey_usb::Result<T>>;

/// Lease renewals from the image RPC's request stream.
pub(crate) struct ImageRenewals(pub(crate) futures::stream::BoxStream<'static, ()>);

impl std::fmt::Debug for ImageRenewals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ImageRenewals")
    }
}

/// One stored BLE bond of a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BondInfo {
    /// Identity address of the bonded host, little-endian as on air.
    pub bd_addr: [u8; 6],
    /// That host holds the unit's BLE link right now.
    pub connected: bool,
    /// The bonded host is this computer's Bluetooth adapter.
    pub this_computer: bool,
}

/// How a system Bluetooth pairing ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SystemPairingOutcome {
    Paired,
    /// Every bond slot of the unit is in use.
    BondsFull,
    Timeout,
    Cancelled,
    NotBleMode,
}

/// Why a pairing made no bond, as text for the user.
pub(super) fn pairing_failure(error: PairingError) -> &'static str {
    match error {
        PairingError::Timeout => "Pairing timed out",
        PairingError::Cancelled => "Pairing cancelled",
        PairingError::NotBleMode => "The tracker isn't using Bluetooth",
        PairingError::BondsFull => {
            "The tracker can't keep any more pairings. Forget one of them first"
        }
        PairingError::Unknown(_) => {
            "The tracker gave a reason this version of Odyssey doesn't know"
        }
    }
}

/// Commands for one device's handler task.
#[derive(Debug)]
pub(crate) enum DeviceTaskMessage {
    ResetZero(Reply<ZeroOutcome>),
    /// Capture on the unit's USB events endpoint, under its handler's ownership.
    /// Each `renewals` item extends the device lease. Its end stops capture.
    StartImages {
        config: odyssey_protocol::image::ImageStreamConfig,
        renewals: ImageRenewals,
        reply: Reply<Result<super::image_stream::ImageResponseStream, tonic::Status>>,
    },
    Reboot {
        reply: Reply<()>,
    },
    SaveZero(Reply<ZeroOutcome>),
    /// Whether the experimental auto exposure is on.
    GetAutoExposure {
        reply: Reply<bool>,
    },
    SubscribeTrackerScreens(
        Reply<watch::Receiver<odyssey_hub_server_interface::TrackerScreensReply>>,
    ),
    /// Brings the tracker in line with its group. Its screens have to be checked again.
    FollowScreenGroup {
        reply: Reply<()>,
    },
    /// Gives the tracker an exposure and gain of its own.
    SetOwnExposure {
        preset: odyssey_hub_common::config::ScreenExposurePreset,
        reply: Reply<()>,
    },
    SetExposureMode {
        mode: odyssey_hub_common::config::ExposureMode,
        reply: Reply<()>,
    },
    /// The live sight origin in meters, `None` while the default is assumed.
    GetSightOffset(Reply<Option<[f32; 2]>>),
    /// Send a vendor packet. The USB layer rejects invalid tags and payloads over
    /// `VendorData::CAPACITY` bytes.
    WriteVendor(u8, Vec<u8>),
    /// Send a marker hint on the events link, for units whose protocol carries it.
    MarkerHint(odyssey_protocol::marker_hint::MarkerHint),
    /// Send one acknowledged OTA frame and return the device's raw OTA status.
    OtaExchange {
        frame: Vec<u8>,
        reply: Reply<odyssey_protocol::v1::OtaStatus>,
    },
    /// Write one nRF DFU data object of a USB tracker's image.
    WriteOtaObject {
        total: u32,
        offset: u32,
        bytes: Vec<u8>,
        crc: u32,
        reply: Reply<()>,
    },
    Zero {
        /// Where the sight line starts on the tracker, or `None` to keep it.
        translation: Option<Translation3<f32>>,
        target: Point2<f32>,
        /// What the user aimed with, or `None` for the tracker's own state.
        tracking_event: Option<TrackingEvent>,
        reply: Reply<ZeroOutcome>,
    },
    ClearZero(Reply<ZeroOutcome>),
    /// Puts back the zero that the last `ResetZero` or `ClearZero` replaced.
    UndoZeroChange(Reply<ZeroOutcome>),
    /// Read a sensor register.
    ReadRegister {
        port: Port,
        bank: u8,
        address: u8,
        reply: Reply<u8>,
    },
    /// Write a sensor register.
    WriteRegister {
        port: Port,
        bank: u8,
        address: u8,
        data: u8,
        reply: Reply<()>,
    },
    /// Read a config value (impact threshold, suppress ms).
    ReadConfig {
        /// 0 is the impact threshold, 1 the time without shots after one.
        kind: u8,
        reply: Reply<u8>,
    },
    /// Write a device config value.
    WriteConfig {
        /// As in [`Self::ReadConfig`].
        kind: u8,
        value: u8,
        reply: Reply<()>,
    },
    /// Persist the current settings to the device's flash.
    FlashSettings {
        reply: Reply<()>,
    },
    /// Enter BLE pairing mode. The reply comes once pairing mode is entered. The
    /// pairing outcome arrives later as a `PairingResult` event.
    StartPairing {
        timeout_ms: u32,
        reply: Reply<()>,
    },
    /// Cancel an in-progress pairing operation.
    CancelPairing {
        reply: Reply<()>,
    },
    /// The unit's USB cable, for the dongle to pair with it.
    PairingLink {
        reply: Reply<VmDevice>,
    },
    /// The net core version read back from the application. Sent by the
    /// probe that starts when the control endpoint attaches, because the
    /// application only learns it once its BLE controller has answered. Marks the
    /// reading as settled (`Device::netcore_known`), including a settled unknown.
    SetNetCoreVersion(FirmwareVersion),
    /// The installed bootloader's version read back from the application, unknown
    /// when the bootloader predates reporting. Sent by the probe that starts with the
    /// control endpoint or, for a unit with no cable, the Bluetooth events link.
    SetBootloaderVersion(FirmwareVersion),
    /// List the unit's stored BLE bonds. Needs a USB control link and a unit that lists
    /// `BOND_MANAGEMENT`.
    ListBonds {
        reply: Reply<Vec<BondInfo>>,
    },
    /// Remove one stored BLE bond by identity address. Same requirements as `ListBonds`.
    RemoveBond {
        bd_addr: [u8; 6],
        reply: Reply<()>,
    },
    /// Put the unit in pairing mode over USB and pair this computer's Bluetooth adapter
    /// with it. The reply comes once the pairing is settled.
    PairSystemBluetooth {
        timeout_ms: u32,
        reply: Reply<SystemPairingOutcome>,
    },
    /// Clear every bond of the tracker. A dongle's are cleared with
    /// [`DongleTaskMessage::ClearBonds`].
    ClearBond {
        reply: Reply<()>,
    },
    /// Set the transport mode (USB or BLE). Firmware with a manual transport persists
    /// it and applies it after a reboot. For automatic firmware the handler answers
    /// with the link in use and sends nothing to the unit.
    SetTransportMode {
        usb_mode: bool,
        reply: Reply<bool>,
    },
    /// The device firmware persists the name to flash and updates its BLE advertising.
    SetDeviceName {
        name: String,
        reply: Reply<()>,
    },
    /// Attach an events device (BLE mux) to a handler, which enables its sensor streams.
    /// For automatic firmware on USB it becomes the standby link.
    AddEventsDevice {
        device: VmDevice,
        hub: MuxDevice,
        address: [u8; 6],
        owner: Arc<()>,
    },
    /// Attach a control device (direct USB, also in BLE transport mode) to a handler.
    AddControlDevice {
        device: VmDevice,
        dfu: bool,
        transport_selection: TransportSelection,
    },
    /// The direct USB connection went away.
    RemoveControlDevice,
    /// The BLE mux connection went away.
    RemoveEventsDevice(Arc<()>),
}

/// What a message does to a camera that sends images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ImageConflict {
    /// It leaves the sensor alone, or checks for images itself.
    None,
    /// It uses the sensor or replaces a link, so the images have to end first.
    EndsImages,
    /// It also reaches sensor settings, which a tracker that needs a reboot after its images can't
    /// serve before that.
    NeedsSettings,
}

impl DeviceTaskMessage {
    /// Whether the message would fill the log: marker hints come ten times a second while a
    /// tracker tracks, and the update messages carry the whole firmware.
    pub(super) fn is_bulk(&self) -> bool {
        matches!(
            self,
            Self::MarkerHint(_) | Self::OtaExchange { .. } | Self::WriteOtaObject { .. }
        )
    }

    pub(super) fn image_conflict(&self) -> ImageConflict {
        match self {
            Self::ReadRegister { .. }
            | Self::WriteRegister { .. }
            | Self::ReadConfig { .. }
            | Self::WriteConfig { .. }
            | Self::FlashSettings { .. } => ImageConflict::NeedsSettings,
            Self::OtaExchange { .. }
            | Self::WriteOtaObject { .. }
            | Self::SetTransportMode { .. }
            | Self::AddControlDevice { .. }
            | Self::RemoveControlDevice => ImageConflict::EndsImages,
            Self::ResetZero(_)
            | Self::StartImages { .. }
            | Self::Reboot { .. }
            | Self::SaveZero(_)
            | Self::GetAutoExposure { .. }
            | Self::SubscribeTrackerScreens(_)
            | Self::FollowScreenGroup { .. }
            | Self::SetOwnExposure { .. }
            | Self::SetExposureMode { .. }
            | Self::GetSightOffset(_)
            | Self::WriteVendor(..)
            | Self::MarkerHint(_)
            | Self::Zero { .. }
            | Self::ClearZero(_)
            | Self::UndoZeroChange(_)
            | Self::StartPairing { .. }
            | Self::CancelPairing { .. }
            | Self::PairingLink { .. }
            | Self::SetNetCoreVersion(_)
            | Self::SetBootloaderVersion(_)
            | Self::ListBonds { .. }
            | Self::RemoveBond { .. }
            | Self::PairSystemBluetooth { .. }
            | Self::ClearBond { .. }
            | Self::SetDeviceName { .. }
            | Self::AddEventsDevice { .. }
            | Self::RemoveEventsDevice(_) => ImageConflict::None,
        }
    }

    /// Answers a request that [`ImageConflict::NeedsSettings`] with `reason`.
    pub(super) fn refuse_settings(self, reason: &str) {
        match self {
            Self::ReadRegister { reply, .. } | Self::ReadConfig { reply, .. } => {
                let _ = reply.send(Err(reason.into()));
            }
            Self::WriteRegister { reply, .. }
            | Self::WriteConfig { reply, .. }
            | Self::FlashSettings { reply } => {
                let _ = reply.send(Err(reason.into()));
            }
            // Whoever waits for a reply gets an error once it is dropped here.
            _ => {}
        }
    }
}

/// Commands for a dongle's hub manager task.
pub(crate) enum DongleTaskMessage {
    StartPairing {
        timeout_ms: u32,
        reply: Reply<()>,
    },
    CancelPairing {
        reply: Reply<()>,
    },
    /// Pairs the dongle with a unit that is plugged in, too.
    PairTracker {
        tracker: VmDevice,
        reply: Reply<DonglePairing>,
    },
    ClearBonds {
        reply: Reply<()>,
    },
    Accessory {
        command: odyssey_protocol::accessory::Command,
        reply: AccessoryReply<odyssey_protocol::accessory::Reply>,
    },
    MarkerOta {
        request: Box<odyssey_protocol::v1::MarkerOtaExchange>,
        reply: AccessoryReply<odyssey_protocol::v1::MarkerOtaReply>,
    },
    /// Answered with `None` by firmware that can't tell.
    ListAccessoryBonds {
        reply: AccessoryReply<Option<Vec<[u8; 6]>>>,
    },
    RemoveAccessoryBond {
        address: [u8; 6],
        reply: AccessoryReply<()>,
    },
    SubscribeAccessoryEvents {
        reply: AccessoryReply<tokio::sync::broadcast::Receiver<odyssey_protocol::accessory::Event>>,
    },
}

/// Whether the hub can talk to a dongle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DongleState {
    #[default]
    Ready,
    /// The firmware predates postcard format generation 1. It is updated through its
    /// bootloader; nothing is sent to it.
    UpdateRequired,
    /// The firmware's minimum supported wire-protocol version exceeds this Desktop build's
    /// maximum supported wire-protocol version; nothing is sent to it.
    DesktopUpdateRequired,
    /// The system doesn't let the hub open it.
    Refused(Refusal),
}

/// A tracker that a dongle is paired with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BondedTracker {
    /// Its BLE address.
    pub address: [u8; 6],
    /// Empty if it has no name, or nobody knows it.
    pub name: String,
}

/// A dongle as the dongle list shows it.
#[derive(Clone, Debug)]
pub(crate) struct DongleInfo {
    /// USB serial number.
    pub id: String,
    /// Newest protocol version the dongle speaks.
    pub protocol_version: [u16; 3],
    pub firmware_version: [u32; 3],
    /// Full identity from `Hello`; [`FirmwareVersion::default`] when unreadable.
    pub firmware_identity: FirmwareVersion,
    /// BLE addresses of the connected ATS units.
    pub connected_devices: Vec<[u8; 6]>,
    pub bonded_trackers: Vec<BondedTracker>,
    pub state: DongleState,
}

/// Messages emitted by `device_tasks` to the rest of the system.
pub(crate) enum Message {
    /// A handler serves the device and takes commands for it here.
    Connect(Device, mpsc::Sender<DeviceTaskMessage>),
    /// The handler of the device ended.
    Disconnect(Device),
    /// Device metadata changed (e.g. capabilities).
    UpdateDevice(Device),
    /// A device was found that gets no handler.
    Found(Finder, Device),
    /// A device that was [`Self::Found`] is gone.
    Lost(Finder, [u8; 6]),
    /// Only the name of the device with this UUID changed.
    UpdateName([u8; 6], String),
    DongleConnect(DongleInfo, mpsc::Sender<DongleTaskMessage>),
    DongleUpdate(DongleInfo),
    /// Carries the dongle id.
    DongleDisconnect(String),
}
