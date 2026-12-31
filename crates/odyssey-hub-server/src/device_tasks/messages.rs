//! The messages between the device tasks and the rest of the hub: commands for a unit's
//! handler or a dongle's hub manager, and the reports that keep the server's lists current.

use std::sync::Arc;

use nalgebra::{Point2, Translation3};
use odyssey_hub_common::bond::{Bond, SystemPairingResult};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::{DongleInfo, DonglePairing};
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_common::screens::TrackerScreens;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_protocol::Port;
use odyssey_protocol::v1::{PairingError, ShotDetectionMode, ShotDetectionModes};
use odyssey_usb::device::{MuxDevice, VmDevice};
use tokio::sync::{mpsc, oneshot, watch};

use super::image_stream::{ImageError, ImageFrames};
use crate::device_list::Finder;

/// Answer channel of a request: the value, or why it failed.
pub(crate) type Reply<T> = oneshot::Sender<Result<T, TaskError>>;

/// Why a task didn't do what it was asked. The text goes to people, and clients tell the variants
/// apart, except for [`Self::Other`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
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

/// Why a pairing made no bond, as text for the user.
pub(super) fn pairing_failure(error: PairingError) -> &'static str {
    match error {
        PairingError::Timeout => "Pairing timed out",
        PairingError::Cancelled => "Pairing cancelled",
        PairingError::BondsFull => {
            "The tracker can't keep any more pairings. Forget one of them first"
        }
        PairingError::Unknown(_) => {
            "The tracker gave a reason this version of Odyssey doesn't know"
        }
    }
}

/// A setting for when a tracker reports a shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpactSetting {
    /// How hard the hit has to be.
    Threshold,
    /// How many milliseconds have to pass after a shot.
    SuppressMs,
}

/// Commands for one device's handler task.
#[derive(Debug)]
pub(crate) enum DeviceTaskMessage {
    ResetZero(Reply<ZeroOutcome>),
    /// Capture on the unit's USB events endpoint, under its handler's ownership.
    /// Dropping the frames stops it.
    StartImages {
        config: odyssey_protocol::image::ImageStreamConfig,
        reply: Reply<Result<ImageFrames, ImageError>>,
    },
    Reboot {
        reply: Reply<()>,
    },
    SaveZero(Reply<ZeroOutcome>),
    /// Whether the experimental auto exposure is on.
    GetAutoExposure {
        reply: Reply<bool>,
    },
    SubscribeTrackerScreens(Reply<watch::Receiver<TrackerScreens>>),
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
    ReadConfig {
        setting: ImpactSetting,
        reply: Reply<u8>,
    },
    WriteConfig {
        setting: ImpactSetting,
        value: u8,
        reply: Reply<()>,
    },
    /// The shot detection modes of the tracker, and the one it uses.
    GetShotDetectionModes {
        reply: Reply<ShotDetectionModes>,
    },
    SetShotDetectionMode {
        mode: ShotDetectionMode,
        reply: Reply<()>,
    },
    /// Persist the current settings to the device's flash.
    FlashSettings {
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
        reply: Reply<Vec<Bond>>,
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
        reply: Reply<SystemPairingResult>,
    },
    /// Clear every bond of the tracker. A dongle's are cleared with
    /// [`DongleTaskMessage::ClearBonds`].
    ClearBond {
        reply: Reply<()>,
    },
    /// The device firmware persists the name to flash and updates its BLE advertising.
    SetDeviceName {
        name: String,
        reply: Reply<()>,
    },
    /// Attach an events device (BLE mux) to a handler, which enables its sensor streams.
    /// While the unit is plugged in, it becomes the standby link.
    AddRadio {
        device: VmDevice,
        hub: MuxDevice,
        address: [u8; 6],
        owner: Arc<()>,
    },
    /// Attach a USB cable to a handler, for control and events.
    AddCable {
        device: VmDevice,
        dfu: bool,
    },
    /// The direct USB connection went away.
    RemoveCable,
    /// The BLE mux connection went away.
    RemoveRadio(Arc<()>),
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
    /// Whether the message would fill the log. The update messages carry the whole firmware.
    pub(super) fn is_bulk(&self) -> bool {
        matches!(self, Self::OtaExchange { .. } | Self::WriteOtaObject { .. })
    }

    pub(super) fn image_conflict(&self) -> ImageConflict {
        match self {
            Self::ReadRegister { .. }
            | Self::WriteRegister { .. }
            | Self::ReadConfig { .. }
            | Self::WriteConfig { .. }
            | Self::GetShotDetectionModes { .. }
            | Self::SetShotDetectionMode { .. }
            | Self::FlashSettings { .. } => ImageConflict::NeedsSettings,
            Self::OtaExchange { .. }
            | Self::WriteOtaObject { .. }
            | Self::AddCable { .. }
            | Self::RemoveCable => ImageConflict::EndsImages,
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
            | Self::Zero { .. }
            | Self::ClearZero(_)
            | Self::UndoZeroChange(_)
            | Self::PairingLink { .. }
            | Self::SetNetCoreVersion(_)
            | Self::SetBootloaderVersion(_)
            | Self::ListBonds { .. }
            | Self::RemoveBond { .. }
            | Self::PairSystemBluetooth { .. }
            | Self::ClearBond { .. }
            | Self::SetDeviceName { .. }
            | Self::AddRadio { .. }
            | Self::RemoveRadio(_) => ImageConflict::None,
        }
    }

    /// Answers a request that [`ImageConflict::NeedsSettings`] with `reason`.
    pub(super) fn refuse_settings(self, reason: &str) {
        match self {
            Self::ReadRegister { reply, .. } | Self::ReadConfig { reply, .. } => {
                let _ = reply.send(Err(reason.into()));
            }
            Self::GetShotDetectionModes { reply } => {
                let _ = reply.send(Err(reason.into()));
            }
            Self::WriteRegister { reply, .. }
            | Self::WriteConfig { reply, .. }
            | Self::SetShotDetectionMode { reply, .. }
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
