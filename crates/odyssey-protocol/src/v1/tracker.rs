//! Messages between a host and a tracker: requests, responses, events, and streamed reports.

use odyssey_protocol_macros::protocol_type;

use super::{
    BondRecord, BondRef, BondSlot, ConfigId, ConfigValue, Error, Hello, HostHello, OtaRequest,
    OtaStatus, PairingResult, PairingStart, PropId, ShotDetectionMode, ShotDetectionModes, Stream,
    StreamAction, Vendor,
};
use crate::control::MAX_BONDS;
use crate::image::{ImageChunk, ImageCommand, ImageObject, ImageStatus};
use crate::legacy::CombinedMarkersReport;
use crate::marker_hint::MarkerHint;
use crate::pag7665::{Exposure, Gain};
use crate::{
    BatteryReport, DeviceName, FirmwareVersion, ImpactReport, ImuBatch, ImuReport, List,
    MarkersReport, ReadRegisterResponse, Register, SparseMarkersReport, SpotsReport, WriteRegister,
};

/// Manual PAG exposure and analog gain values, configured together.
///
/// Exposure uses 100 µs steps in range `1..=127`. Gain is the PAG analog gain register value in
/// range `1..=8`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackingExposure {
    /// Exposure in 100 µs steps.
    pub exposure: u8,
    /// PAG analog gain register value.
    pub gain: u8,
}

impl TrackingExposure {
    /// Returns whether both values are in range. A tracker can still refuse an exposure that is too
    /// long for its frame rate.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn is_valid(self) -> bool {
        Exposure::STEPS.contains(&self.exposure) && Gain::RANGE.contains(&self.gain)
    }
}

/// Enables or disables one report stream, or disables all of them, for the link it arrives on.
///
/// Each link has its own streams. They end with the USB connection or the BLE session.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamUpdate {
    /// Stream to change. Ignored for [`StreamAction::DisableAll`].
    pub stream: Stream,
    /// Action to take on the stream.
    pub action: StreamAction,
}

/// Message from the host to a unit, sent on the control channel. The unit answers a `Request`
/// with a [`UnitMsg::Response`] carrying the same id.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum HostMsg {
    /// One request. The host chooses `id`, which is never 0.
    Request {
        /// Request id, echoed by the response.
        id: u16,
        /// What to do.
        body: Request,
    },
}

/// Request from a host to a tracker.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum Request {
    /// Lists endpoint keys implemented by this firmware.
    SupportedEndpoints,
    /// First request on every link. Answered with [`Response::Hello`].
    Hello(HostHello),
    /// Reads a property. Answered with [`Response::Prop`].
    ReadProp(PropId),
    /// Reads a configuration value. Answered with [`Response::Config`].
    ReadConfig(ConfigId),
    /// Writes a configuration value. Answered with [`Response::Ok`] once the value is applied. The
    /// value is not saved until [`Request::FlashSettings`].
    WriteConfig(ConfigValue),
    /// Writes the settings to flash. Answered with [`Response::Ok`] when the write has settled.
    FlashSettings,
    /// Sets the unit's name. Answered with [`Response::Ok`].
    SetName(DeviceName),
    /// Lists the stored bonds. Answered with [`Response::Bonds`].
    ListBonds,
    /// Stores a bond. Answered with [`Response::Ok`], or [`Error::Failed`] if the bond store is
    /// full.
    AddBond(BondRecord),
    /// Removes a bond and drops its link. Answered with [`Response::Ok`], or
    /// [`Error::InvalidArgument`] if no bond has the address.
    RemoveBond(BondRef),
    /// Removes every bond. Answered with [`Response::Ok`].
    ClearBonds,
    /// Opens the pairing window for a new host. Answered with [`Response::Ok`] once the window is
    /// open. The outcome follows as [`UnitMsg::PairingResult`].
    StartPairing(PairingStart),
    /// Closes the pairing window. Answered with [`Response::Ok`]. If pairing was in progress,
    /// [`UnitMsg::PairingResult`] follows with
    /// [`PairingError::Cancelled`](super::PairingError::Cancelled).
    CancelPairing,
    /// Restarts the unit. Answered with [`Response::Ok`] before the unit resets.
    Reboot,
    /// Enables or disables report streams. Answered with [`Response::Ok`].
    StreamUpdate(StreamUpdate),
    /// Reads a sensor register. Answered with [`Response::Register`].
    ReadRegister(Register),
    /// Writes a sensor register. Answered with [`Response::Ok`].
    WriteRegister(WriteRegister),
    /// Tells the unit where the hub found the markers. Answered with [`Response::Ok`]. A hint that
    /// fails `MarkerHint::validate` is dropped without an error.
    MarkerHint(MarkerHint),
    /// Opaque vendor message. Answered with [`Response::Ok`].
    Vendor(Vendor),
    /// Starts, renews, or stops a capture. Answered with [`Response::Ok`]. The status follows as
    /// [`UnitMsg::ImageStatus`].
    ImageCommand(ImageCommand),
    /// One OTA step. Answered with [`Response::Ota`].
    Ota(OtaRequest),
    /// Turns the unit off. Answered with [`Response::Ok`] before the unit resets into faux-off.
    PowerOff,
    /// Carries a DFU control point write or a packet write. Only receipt packets get replies.
    NrfDfu(OtaRequest),
    /// Reads the sensor's experimental auto exposure setting.
    GetAutoExposure,
    /// Enables or disables experimental auto exposure. Answered with [`Response::Ok`].
    SetAutoExposure(bool),
    /// Sets manual exposure and gain atomically and disables experimental auto exposure. The
    /// configured pair remains available to [`Request::FlashSettings`] for persistence.
    ///
    /// Exposure must fit the configured frame rate and sensor readout timing; invalid exposure
    /// or gain returns [`Error::InvalidArgument`].
    SetTrackingExposure(TrackingExposure),
    /// Reads the shot detection modes of the tracker. Answered with
    /// [`Response::ShotDetectionModes`].
    GetShotDetectionModes,
    /// Chooses the shot detection mode. Answered with [`Response::Ok`], or
    /// [`Error::InvalidArgument`] if the tracker does not have it. The choice is not saved until
    /// [`Request::FlashSettings`].
    SetShotDetectionMode(ShotDetectionMode),
}

/// Property value answering [`Request::ReadProp`]. Variants follow [`PropId`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prop {
    /// Hardware uuid, least significant byte first.
    Uuid(#[cfg_attr(feature = "serde", serde(with = "serde_bytes"))] [u8; 6]),
    /// USB product id.
    ProductId(u16),
    /// User-assigned name.
    Name(DeviceName),
    /// Identity of the running net-core firmware, or unknown when the net core does not report
    /// one.
    NetCoreVersion(FirmwareVersion),
    /// Identity of the installed stage2 bootloader, or unknown when the bootloader is too old to
    /// report it.
    BootloaderVersion(FirmwareVersion),
    /// Complete firmware identity.
    FirmwareVersion(FirmwareVersion),
}

/// Successful answer to a [`Request`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum Response {
    /// The request succeeded and returns nothing.
    Ok,
    /// Answers [`Request::SupportedEndpoints`].
    SupportedEndpoints(List<super::WireKey, { super::MAX_SUPPORTED_ENDPOINTS }>),
    /// Answers [`Request::Hello`].
    Hello(Hello),
    /// Answers [`Request::ReadProp`].
    Prop(Prop),
    /// Answers [`Request::ReadConfig`].
    Config(ConfigValue),
    /// Answers [`Request::ListBonds`].
    Bonds(List<BondSlot, MAX_BONDS>),
    /// Answers [`Request::ReadRegister`].
    Register(ReadRegisterResponse),
    /// Answers [`Request::Ota`].
    Ota(OtaStatus),
    /// Carries a DFU control point notification.
    NrfDfu(crate::ota::nrf_dfu::Reply),
    /// Answers [`Request::GetAutoExposure`].
    AutoExposure(bool),
    /// Answers [`Request::GetShotDetectionModes`].
    ShotDetectionModes(ShotDetectionModes),
}

/// Message from a unit to the host: every response, event, and report on either channel.
///
/// Stream reports come first, so their tags stay one byte as the enum grows.
/// A host decodes the data channel and the control channel with this one type.
///
/// Since: Unreleased.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
// Firmware never receives a unit message, so its build leaves the decoder out.
#[cfg_attr(
    all(feature = "serde", any(feature = "std", not(feature = "device"))),
    derive(serde::Deserialize)
)]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Debug)]
pub enum UnitMsg {
    /// Marker positions, one slot per marker.
    MarkersReport(MarkersReport),
    /// Marker positions without the empty slots.
    SparseMarkersReport(SparseMarkersReport),
    /// Mean motion over one interval. Trackers send [`Self::ImuBatch`] instead, but recordings from
    /// before that hold these.
    ImuReport(ImuReport),
    /// Every IMU sample of one interval.
    ImuBatch(ImuBatch),
    /// An impact was detected.
    ImpactReport(ImpactReport),
    /// Battery level.
    BatteryReport(BatteryReport),
    /// Markers from the near-field and wide-field sensors of the two-sensor legacy units.
    LegacyCombinedMarkersReport(CombinedMarkersReport),
    /// Sent only while the host requests spot diagnostics.
    SpotsReport(SpotsReport),
    /// Answer to the request with the same `id`.
    Response {
        /// Id of the request.
        id: u16,
        /// Endpoint key echoed from the request, or the generic error key.
        key: super::WireKey,
        /// The answer, or the reason the unit refused the request.
        result: Result<Response, Error>,
    },
    /// Outcome of a pairing attempt.
    PairingResult(PairingResult),
    /// Status of the capture session.
    ImageStatus(ImageStatus),
    /// Pixels of the captured frame.
    ImageChunk(ImageChunk),
    /// One object sample of the captured frame.
    ImageObject(ImageObject),
    /// Opaque vendor message.
    Vendor(Vendor),
}

impl From<MarkersReport> for UnitMsg {
    /// Picks the marker form with the shorter postcard encoding: the dense form when
    /// at most one slot is empty, the sparse form otherwise.
    fn from(report: MarkersReport) -> Self {
        let sparse = SparseMarkersReport::from(report);
        // Sparse spends a mask of up to three bytes and a count byte; dense spends two
        // bytes on each empty slot.
        if sparse.points.len() <= 14 {
            Self::SparseMarkersReport(sparse)
        } else {
            Self::MarkersReport(report)
        }
    }
}

impl UnitMsg {
    /// Returns `true` if this is a streamed report. BLE carries reports on the data channel and
    /// every other unit message on the control channel, so a burst of reports cannot delay a
    /// response.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn is_report(&self) -> bool {
        match self {
            Self::MarkersReport(_)
            | Self::SparseMarkersReport(_)
            | Self::ImuReport(_)
            | Self::ImuBatch(_)
            | Self::ImpactReport(_)
            | Self::BatteryReport(_)
            | Self::LegacyCombinedMarkersReport(_)
            | Self::SpotsReport(_) => true,
            Self::Response { .. }
            | Self::PairingResult(_)
            | Self::ImageStatus(_)
            | Self::ImageChunk(_)
            | Self::ImageObject(_)
            | Self::Vendor(_) => false,
        }
    }

    /// Returns the samples of `self` followed by those of `next`, as one `ImuBatch`.
    ///
    /// Returns `None` unless both are batches, `next` continues where `self` ends, and the samples
    /// fit in one batch. A sender uses this to merge batches that are queued back to back.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn join_imu(&self, next: &Self) -> Option<Self> {
        match (self, next) {
            (Self::ImuBatch(batch), Self::ImuBatch(next)) => batch.join(next).map(Self::ImuBatch),
            _ => None,
        }
    }
}
