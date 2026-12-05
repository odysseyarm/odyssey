use odyssey_protocol_macros::protocol_type;

use super::{
    BondRecord, BondRef, BondSlot, ConfigId, ConfigValue, Error, Hello, HostHello, OtaRequest,
    OtaStatus, PairingResult, PairingStart, PropId, Stream, StreamAction, TransportMode, Vendor,
};
use crate::control::MAX_BONDS;
use crate::image::{ImageChunk, ImageCommand, ImageObject, ImageStatus};
use crate::legacy::CombinedMarkersReport;
use crate::marker_hint::MarkerHint;
use crate::{
    AccelBatch, AccelReport, BatteryReport, DeviceName, FirmwareVersionString, ImpactReport, List,
    MarkersReport, ReadRegisterResponse, Register, SparseMarkersReport, WriteRegister,
};

/// Switches one report stream.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamUpdate {
    /// Stream to switch. Ignored for [`StreamAction::DisableAll`].
    pub stream: Stream,
    /// What to do with it.
    pub action: StreamAction,
}

/// Host to unit. Sent on the control channel; the unit answers a `Request` with a
/// [`UnitMsg::Response`] carrying the same id.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum HostMsg {
    /// One request. `id` is never 0 and is chosen by the host.
    Request {
        /// Echoed by the response.
        id: u16,
        /// What to do.
        body: Request,
    },
}

/// What a host asks a tracker.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum Request {
    /// First request on every link. Answered with [`Response::Hello`].
    Hello(HostHello),
    /// Answered with [`Response::Prop`].
    ReadProp(PropId),
    /// Answered with [`Response::Config`].
    ReadConfig(ConfigId),
    /// Answered with [`Response::Ok`] once the value is applied.
    WriteConfig(ConfigValue),
    /// Writes the settings to flash. Answered with [`Response::Ok`] when the write has settled.
    FlashSettings,
    /// Answered with [`Response::Ok`].
    SetName(DeviceName),
    /// Answered with [`Response::Bonds`].
    ListBonds,
    /// Answered with [`Response::Ok`], or [`Error::Failed`] when the bond store is full.
    AddBond(BondRecord),
    /// Drops the bond and its link. Answered with [`Response::Ok`], or
    /// [`Error::InvalidArgument`] when no bond has the address.
    RemoveBond(BondRef),
    /// Answered with [`Response::Ok`].
    ClearBonds,
    /// Answered with [`Response::Ok`] when the window opens; the outcome follows as
    /// [`UnitMsg::PairingResult`].
    StartPairing(PairingStart),
    /// Answered with [`Response::Ok`].
    CancelPairing,
    /// Answered with [`Response::TransportMode`].
    GetTransportMode,
    /// Answered with [`Response::TransportMode`].
    SetTransportMode(TransportMode),
    /// Answered with [`Response::Ok`] before the unit resets.
    Reboot,
    StreamUpdate(StreamUpdate),
    /// Answered with [`Response::Register`].
    ReadRegister(Register),
    /// Answered with [`Response::Ok`].
    WriteRegister(WriteRegister),
    /// Answered with [`Response::Ok`]. A hint that fails `MarkerHint::validate` is dropped
    /// without an error.
    MarkerHint(MarkerHint),
    /// Opaque vendor message. Answered with [`Response::Ok`].
    Vendor(Vendor),
    /// Starts, renews or stops a capture. Answered with [`Response::Ok`]; the status follows as
    /// [`UnitMsg::ImageStatus`].
    ImageCommand(ImageCommand),
    /// One OTA step. Answered with [`Response::Ota`].
    Ota(OtaRequest),
    /// Answered with [`Response::Ok`] before the unit resets into faux-off.
    PowerOff,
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
    /// Release counter of the net core firmware, 0 when unknown.
    NetCoreRelease(u16),
    /// Stage2 bootloader version, `[0, 0, 0]` when it predates reporting.
    BootloaderVersion([u32; 3]),
    /// Complete firmware identity.
    FirmwareVersion(FirmwareVersionString),
}

/// Successful answer to a [`Request`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum Response {
    /// The request succeeded and returns nothing.
    Ok,
    /// Answers [`Request::Hello`].
    Hello(Hello),
    /// Answers [`Request::ReadProp`].
    Prop(Prop),
    /// Answers [`Request::ReadConfig`].
    Config(ConfigValue),
    /// Answers [`Request::ListBonds`].
    Bonds(List<BondSlot, MAX_BONDS>),
    /// Answers both [`Request::GetTransportMode`] and [`Request::SetTransportMode`].
    TransportMode(TransportMode),
    /// Answers [`Request::ReadRegister`].
    Register(ReadRegisterResponse),
    /// Answers [`Request::Ota`].
    Ota(OtaStatus),
}

/// Unit to host: every response, event and report on either channel.
///
/// Stream reports come first so their tags stay one byte as the enum grows.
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
#[cfg_attr(feature = "schema", derive(odyssey_protocol_macros::PostcardSchema))]
#[derive(Clone, Debug)]
pub enum UnitMsg {
    /// Marker positions, one slot per marker.
    MarkersReport(MarkersReport),
    /// Marker positions without the empty slots.
    SparseMarkersReport(SparseMarkersReport),
    /// One IMU report.
    AccelReport(AccelReport),
    /// IMU reports that were queued together.
    AccelBatch(AccelBatch),
    /// An impact was detected.
    ImpactReport(ImpactReport),
    /// Battery level.
    BatteryReport(BatteryReport),
    /// Markers of the near-field and wide-field sensor of the two-sensor legacy units.
    LegacyCombinedMarkersReport(CombinedMarkersReport),
    /// Answer to the request with the same `id`.
    Response {
        /// Id of the request.
        id: u16,
        /// The answer, or why the unit refused.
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
    /// Whether this is a streamed report. BLE carries reports on the data channel and every
    /// other unit message on the control channel, so a burst of reports cannot delay a response.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn is_report(&self) -> bool {
        matches!(
            self,
            Self::MarkersReport(_)
                | Self::SparseMarkersReport(_)
                | Self::AccelReport(_)
                | Self::AccelBatch(_)
                | Self::ImpactReport(_)
                | Self::BatteryReport(_)
                | Self::LegacyCombinedMarkersReport(_)
        )
    }

    pub(crate) fn accel_reports(&self) -> Option<&[AccelReport]> {
        match self {
            Self::AccelReport(report) => Some(core::slice::from_ref(report)),
            Self::AccelBatch(batch) => Some(&batch.reports),
            _ => None,
        }
    }

    /// The IMU reports of `self` followed by those of `next`, as one `AccelBatch`.
    ///
    /// Returns `None` unless both carry IMU reports and the reports fit one batch. A sender
    /// merges reports that are queued back to back this way; a receiver splits the batch into
    /// single reports again.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn join_accel(&self, next: &Self) -> Option<Self> {
        let mut reports = heapless::Vec::new();
        reports.extend_from_slice(self.accel_reports()?).ok()?;
        reports.extend_from_slice(next.accel_reports()?).ok()?;
        Some(Self::AccelBatch(AccelBatch {
            reports: reports.into(),
        }))
    }
}

#[cfg(feature = "serde")]
message!(HostMsg, 1, requests = 0);
#[cfg(feature = "serde")]
message!(UnitMsg, 13);
