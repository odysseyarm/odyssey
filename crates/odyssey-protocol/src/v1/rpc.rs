//! Control messages are postcard-rpc frames: a 4-byte key, a sequence number, and a payload.
//!
//! A request and its successful reply carry the key of their endpoint, which selects the payload
//! schema before decoding. An event carries the key of its topic. Reports on the data channel
//! keep their one-byte tags and have no header.

use postcard_rpc::header::{VarHeader, VarKey, VarSeq};
use postcard_rpc::{Endpoint, Key, Key4, Topic};
use serde::de::DeserializeOwned;

pub use super::WireKey;
use super::frame::{Decode, Item, Malformed, Message, Reader, exact};
use super::{
    BondRecord, BondRef, BondSlot, BondedDevice, Channel, ConfigId, ConfigValue, DongleRequest,
    DongleResponse, DongleToHost, Error, Hello, HostHello, HostMsg, HostToDongle, MAX_DEVICES,
    MAX_RELAYED_TRANSFER, MarkerOtaExchange, MarkerOtaReply, OtaRequest, OtaStatus, PairingResult,
    PairingStart, Prop, PropId, Request, Response, ShotDetectionMode, ShotDetectionModes,
    StreamUpdate, UnitMsg, UpdateBondName, Vendor,
};
use crate::control::MAX_BONDS;
use crate::image::{ImageChunk, ImageCommand, ImageObject, ImageStatus};
use crate::marker_hint::MarkerHint;
use crate::{DeviceName, List, ReadRegisterResponse, Register, WriteRegister, accessory};

/// Returns the wire form of a schema-derived `key`.
///
/// Since: Unreleased.
#[must_use]
pub const fn wire_key(key: Key) -> WireKey {
    Key4::from_key8(key).to_bytes()
}

/// Returns the wire key of endpoint marker `E`.
///
/// Since: Unreleased.
#[must_use]
pub const fn endpoint_key<E: Endpoint>() -> WireKey {
    wire_key(E::REQ_KEY)
}

const fn same_key(a: WireKey, b: WireKey) -> bool {
    u32::from_le_bytes(a) == u32::from_le_bytes(b)
}

/// Key that every refusal carries in place of its endpoint key.
///
/// [`Error`] encodes as a `u16` code, so adding codes does not change this key.
///
/// Since: Unreleased.
pub const ERROR_KEY: WireKey = wire_key(Key::for_path::<Error>("odyssey/Error"));

/// Key of the tracker `Hello` endpoint, used for identity and update discovery.
pub const HELLO_KEY: WireKey = wire_key(Request::HELLO);
/// Key of the dongle `Hello` endpoint, used for identity and update discovery.
pub const DONGLE_HELLO_KEY: WireKey = wire_key(DongleRequest::HELLO);
/// Key of the tracker OTA endpoint.
pub const OTA_KEY: WireKey = wire_key(Request::OTA);

macro_rules! payload_type {
    () => {
        ()
    };
    ($ty:ty) => {
        $ty
    };
}

macro_rules! write_body {
    ($buffer:expr) => {
        Ok(0)
    };
    ($buffer:expr, $body:expr) => {
        postcard::to_slice($body, $buffer).map(|bytes| bytes.len())
    };
}

macro_rules! read_body {
    ($body:expr, $variant:path) => {
        exact::<()>($body).map(|()| $variant)
    };
    ($body:expr, $variant:path, $ty:ty) => {
        exact::<$ty>($body).map($variant)
    };
}

macro_rules! endpoints {
    ($request:ident => $response:ident in $ep_mod:ident, $registry:ident {
        $($key:ident $path:literal $marker:ident: $command:ident $(($payload:ident: $request_ty:ty))?
            => $reply:ident $(($reply_ty:ty))?;)*
    }) => {
        /// Typed [`postcard_rpc::Endpoint`] markers of these requests.
        ///
        /// The request and the reply carry one key, which hashes the path with both payload
        /// schemas. Changing either schema therefore changes the key, and a peer that disagrees
        /// about the reply refuses the request before it runs.
        pub mod $ep_mod {
            use super::*;
            $(
                #[doc = concat!("Endpoint `", $path, "`.")]
                #[derive(Clone, Copy, Debug)]
                pub struct $marker;

                impl postcard_rpc::Endpoint for $marker {
                    type Request = payload_type!($($request_ty)?);
                    type Response = payload_type!($($reply_ty)?);
                    const PATH: &'static str = $path;
                    const REQ_KEY: Key = Key::for_path::<(
                        payload_type!($($request_ty)?), payload_type!($($reply_ty)?),
                    )>($path);
                    const RESP_KEY: Key = Self::REQ_KEY;
                }
            )*

            #[cfg(all(test, feature = "std"))]
            pub(crate) fn snapshot(out: &mut std::string::String) {
                $(crate::wire_snapshot::endpoint::<$marker>(out);)*
            }
        }
        /// Keys of every endpoint defined by this protocol family.
        ///
        /// Firmware filters this registry to advertise only implemented endpoints.
        ///
        /// Since: Unreleased.
        pub const $registry: &[WireKey] = &[$(wire_key($request::$key)),*];
        const _: () = {
            assert!($registry.len() <= super::MAX_SUPPORTED_ENDPOINTS);
            $(assert!(!same_key(wire_key($request::$key), ERROR_KEY));)*
        };

        impl $request {
            $(
                const $key: Key = <$ep_mod::$marker as postcard_rpc::Endpoint>::REQ_KEY;
            )*

            /// Returns the key derived from this endpoint's path, request schema, and reply schema.
            #[must_use]
            pub fn key(&self) -> WireKey {
                wire_key(self.endpoint_key())
            }

            fn endpoint_key(&self) -> Key {
                match self {
                    $(Self::$command $(($payload))? => {
                        $(let _ = $payload;)?
                        Self::$key
                    })*
                }
            }

            fn write_request(&self, id: u16, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
                let (header, buffer) = write_header(self.key(), VarSeq::Seq2(id), buffer)?;
                let body = match self {
                    $(Self::$command $(($payload))? => write_body!(buffer $(, $payload)?),)*
                }?;
                Ok(header + body)
            }

            #[deny(unreachable_patterns)]
            fn read_request(key: WireKey, body: &[u8]) -> Result<Self, postcard::Error> {
                $(const $key: WireKey = wire_key($request::$key);)*
                match key {
                    $($key => read_body!(body, Self::$command $(, $request_ty)?),)*
                    _ => Err(postcard::Error::DeserializeBadEncoding),
                }
            }

            #[cfg(any(feature = "std", not(feature = "device")))]
            fn read_response(key: WireKey, body: &[u8]) -> Result<$response, postcard::Error> {
                $(const $key: WireKey = wire_key($request::$key);)*
                match key {
                    $($key => read_body!(body, $response::$reply $(, $reply_ty)?),)*
                    _ => Err(postcard::Error::DeserializeBadEncoding),
                }
            }
        }
    };
}

endpoints!(Request => Response in tracker_endpoints, TRACKER_ENDPOINT_KEYS {
    SUPPORTED_ENDPOINTS "odyssey/Request/SupportedEndpoints" SupportedEndpointsEp: SupportedEndpoints => SupportedEndpoints(List<WireKey, 32>);
    HELLO "odyssey/Request/Hello" HelloEp: Hello(body: HostHello) => Hello(Hello);
    READ_PROP "odyssey/Request/ReadProp" ReadPropEp: ReadProp(body: PropId) => Prop(Prop);
    READ_CONFIG "odyssey/Request/ReadConfig" ReadConfigEp: ReadConfig(body: ConfigId) => Config(ConfigValue);
    WRITE_CONFIG "odyssey/Request/WriteConfig" WriteConfigEp: WriteConfig(body: ConfigValue) => Ok;
    FLASH_SETTINGS "odyssey/Request/FlashSettings" FlashSettingsEp: FlashSettings => Ok;
    SET_NAME "odyssey/Request/SetName" SetNameEp: SetName(body: DeviceName) => Ok;
    LIST_BONDS "odyssey/Request/ListBonds" ListBondsEp: ListBonds => Bonds(List<BondSlot, MAX_BONDS>);
    ADD_BOND "odyssey/Request/AddBond" AddBondEp: AddBond(body: BondRecord) => Ok;
    REMOVE_BOND "odyssey/Request/RemoveBond" RemoveBondEp: RemoveBond(body: BondRef) => Ok;
    CLEAR_BONDS "odyssey/Request/ClearBonds" ClearBondsEp: ClearBonds => Ok;
    START_PAIRING "odyssey/Request/StartPairing" StartPairingEp: StartPairing(body: PairingStart) => Ok;
    CANCEL_PAIRING "odyssey/Request/CancelPairing" CancelPairingEp: CancelPairing => Ok;
    REBOOT "odyssey/Request/Reboot" RebootEp: Reboot => Ok;
    STREAM_UPDATE "odyssey/Request/StreamUpdate" StreamUpdateEp: StreamUpdate(body: StreamUpdate) => Ok;
    READ_REGISTER "odyssey/Request/ReadRegister" ReadRegisterEp: ReadRegister(body: Register) => Register(ReadRegisterResponse);
    WRITE_REGISTER "odyssey/Request/WriteRegister" WriteRegisterEp: WriteRegister(body: WriteRegister) => Ok;
    MARKER_HINT "odyssey/Request/MarkerHint" MarkerHintEp: MarkerHint(body: MarkerHint) => Ok;
    VENDOR "odyssey/Request/Vendor" VendorEp: Vendor(body: Vendor) => Ok;
    IMAGE_COMMAND "odyssey/Request/ImageCommand" ImageCommandEp: ImageCommand(body: ImageCommand) => Ok;
    OTA "odyssey/Request/Ota" OtaEp: Ota(body: OtaRequest) => Ota(OtaStatus);
    POWER_OFF "odyssey/Request/PowerOff" PowerOffEp: PowerOff => Ok;
    NRF_DFU "odyssey/Request/NrfDfu" NrfDfuEp: NrfDfu(body: OtaRequest) => NrfDfu(crate::ota::nrf_dfu::Reply);
    GET_AUTO_EXPOSURE "odyssey/Request/GetAutoExposure" GetAutoExposureEp: GetAutoExposure => AutoExposure(bool);
    SET_AUTO_EXPOSURE "odyssey/Request/SetAutoExposure" SetAutoExposureEp: SetAutoExposure(body: bool) => Ok;
    SET_TRACKING_EXPOSURE "odyssey/Request/SetTrackingExposure" SetTrackingExposureEp: SetTrackingExposure(body: crate::v1::TrackingExposure) => Ok;
    GET_SHOT_DETECTION_MODES "odyssey/Request/GetShotDetectionModes" GetShotDetectionModesEp: GetShotDetectionModes => ShotDetectionModes(ShotDetectionModes);
    SET_SHOT_DETECTION_MODE "odyssey/Request/SetShotDetectionMode" SetShotDetectionModeEp: SetShotDetectionMode(body: ShotDetectionMode) => Ok;
});

endpoints!(DongleRequest => DongleResponse in dongle_endpoints, DONGLE_ENDPOINT_KEYS {
    SUPPORTED_ENDPOINTS "odyssey/DongleRequest/SupportedEndpoints" SupportedEndpointsEp: SupportedEndpoints => SupportedEndpoints(List<WireKey, 32>);
    HELLO "odyssey/DongleRequest/Hello" HelloEp: Hello(body: HostHello) => Hello(Hello);
    LIST_DEVICES "odyssey/DongleRequest/ListDevices" ListDevicesEp: ListDevices => Devices(List<[u8; 6], MAX_DEVICES>);
    SUBSCRIBE_DEVICES "odyssey/DongleRequest/SubscribeDevices" SubscribeDevicesEp: SubscribeDevices => Ok;
    UNSUBSCRIBE_DEVICES "odyssey/DongleRequest/UnsubscribeDevices" UnsubscribeDevicesEp: UnsubscribeDevices => Ok;
    LIST_BONDS "odyssey/DongleRequest/ListBonds" ListBondsEp: ListBonds => Bonds(List<BondedDevice, MAX_DEVICES>);
    CLEAR_BONDS "odyssey/DongleRequest/ClearBonds" ClearBondsEp: ClearBonds => Ok;
    ADD_BOND "odyssey/DongleRequest/AddBond" AddBondEp: AddBond(body: BondRecord) => Ok;
    UPDATE_BOND_NAME "odyssey/DongleRequest/UpdateBondName" UpdateBondNameEp: UpdateBondName(body: UpdateBondName) => Ok;
    START_PAIRING "odyssey/DongleRequest/StartPairing" StartPairingEp: StartPairing(body: PairingStart) => Ok;
    CANCEL_PAIRING "odyssey/DongleRequest/CancelPairing" CancelPairingEp: CancelPairing => Ok;
    ACCESSORY "odyssey/DongleRequest/Accessory" AccessoryEp: Accessory(body: accessory::Request) => Ok;
    MARKER_OTA "odyssey/DongleRequest/MarkerOta" MarkerOtaEp: MarkerOta(body: MarkerOtaExchange) => MarkerOta(MarkerOtaReply);
    LIST_ACCESSORY_BONDS "odyssey/DongleRequest/ListAccessoryBonds" ListAccessoryBondsEp: ListAccessoryBonds => AccessoryBonds(List<[u8; 6], { accessory::BOND_CAPACITY }>);
    REMOVE_ACCESSORY_BOND "odyssey/DongleRequest/RemoveAccessoryBond" RemoveAccessoryBondEp: RemoveAccessoryBond(body: [u8; 6]) => Ok;
});

/// Endpoints that a dongle keeps for a host of another protocol version, so that the host can
/// still update the dongle and the devices behind it.
///
/// Since: Unreleased.
pub const DONGLE_UPDATE_ENDPOINT_KEYS: &[WireKey] = &[
    wire_key(DongleRequest::SUPPORTED_ENDPOINTS),
    wire_key(DongleRequest::HELLO),
    wire_key(DongleRequest::LIST_DEVICES),
    wire_key(DongleRequest::SUBSCRIBE_DEVICES),
    wire_key(DongleRequest::UNSUBSCRIBE_DEVICES),
    wire_key(DongleRequest::ACCESSORY),
    wire_key(DongleRequest::MARKER_OTA),
];

impl DongleRequest {
    /// Whether a dongle takes this request from a host of another protocol version.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn allowed_for_update(&self) -> bool {
        match self {
            Self::Accessory(request) => request.command.allowed_for_update(),
            _ => DONGLE_UPDATE_ENDPOINT_KEYS.contains(&self.key()),
        }
    }
}

impl Request {
    /// Whether a tracker that can install firmware takes this request from a host of another
    /// protocol version. `Hello` is not included: it comes first and every tracker takes it.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn allowed_for_update(&self) -> bool {
        matches!(self, Self::Ota(_) | Self::NrfDfu(_))
    }
}

macro_rules! reply_bodies {
    ($response:ident { $($variant:ident $(($body:ident))?),* $(,)? }) => {
        impl $response {
            fn write_body(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
                match self {
                    $(Self::$variant $(($body))? => write_body!(buffer $(, $body)?),)*
                }
            }
        }
    };
}

reply_bodies!(Response { Ok, SupportedEndpoints(body), Hello(body), Prop(body), Config(body), Bonds(body), Register(body), Ota(body), NrfDfu(body), AutoExposure(body), ShotDetectionModes(body) });
reply_bodies!(DongleResponse { Ok, SupportedEndpoints(body), Hello(body), Devices(body), Bonds(body), MarkerOta(body), AccessoryBonds(body) });

macro_rules! topics {
    ($message:ident in $topic_mod:ident {
        $($path:literal $marker:ident: $variant:ident($ty:ty);)*
    }) => {
        /// Typed [`postcard_rpc::Topic`] markers of these events.
        pub mod $topic_mod {
            use super::*;
            $(
                #[doc = concat!("Topic `", $path, "`.")]
                #[derive(Clone, Copy, Debug)]
                pub struct $marker;

                impl Topic for $marker {
                    type Message = $ty;
                    const PATH: &'static str = $path;
                    const TOPIC_KEY: Key = Key::for_path::<$ty>($path);
                }
            )*

            #[cfg(all(test, feature = "std"))]
            pub(crate) fn snapshot(out: &mut std::string::String) {
                $(crate::wire_snapshot::topic::<$marker>(out);)*
            }
        }

        const _: () = {
            $(assert!(!same_key(wire_key(<$topic_mod::$marker as Topic>::TOPIC_KEY), ERROR_KEY));)*
        };

        #[cfg(any(feature = "std", not(feature = "device")))]
        impl $message {
            fn read_topic(key: WireKey, body: &[u8]) -> Option<Result<Self, postcard::Error>> {
                $(if key == wire_key(<$topic_mod::$marker as Topic>::TOPIC_KEY) {
                    return Some(exact::<$ty>(body).map(Self::$variant));
                })*
                None
            }
        }
    };
}

topics!(UnitMsg in unit_topics {
    "odyssey/UnitMsg/PairingResult" PairingResultTopic: PairingResult(PairingResult);
    "odyssey/UnitMsg/ImageStatus" ImageStatusTopic: ImageStatus(ImageStatus);
    "odyssey/UnitMsg/ImageChunk" ImageChunkTopic: ImageChunk(ImageChunk);
    "odyssey/UnitMsg/ImageObject" ImageObjectTopic: ImageObject(ImageObject);
    "odyssey/UnitMsg/Vendor" VendorTopic: Vendor(Vendor);
});

topics!(DongleToHost in dongle_topics {
    "odyssey/DongleToHost/DevicesChanged" DevicesChangedTopic: DevicesChanged(List<[u8; 6], MAX_DEVICES>);
    "odyssey/DongleToHost/PairingResult" PairingResultTopic: PairingResult(PairingResult);
    "odyssey/DongleToHost/AccessoryCompletion" AccessoryCompletionTopic: AccessoryCompletion(accessory::Completion);
    "odyssey/DongleToHost/AccessoryEvent" AccessoryEventTopic: AccessoryEvent(accessory::Event);
});

/// Report tags of [`UnitMsg`]: its variants before `Response`. `SpotsReport` has a tag, but no
/// [`ReportKind`](super::ReportKind).
#[cfg(any(feature = "std", not(feature = "device")))]
const UNIT_REPORTS: u16 = super::ReportKind::ALL.len() as u16 + 1;

/// Sequence number of a topic. A request and its reply carry a nonzero request ID instead.
const TOPIC_SEQ: VarSeq = VarSeq::Seq1(0);

/// Wire form of a `Relay` in both directions. A control relay follows a header with
/// [`RELAY_KEY`]. A data relay from the dongle is this body alone.
#[derive(serde::Deserialize, odyssey_protocol_macros::PostcardSchema)]
struct RelayBody {
    #[serde(with = "serde_bytes")]
    unit: [u8; 6],
    channel: Channel,
    bytes: List<u8, MAX_RELAYED_TRANSFER>,
}

pub(crate) const RELAY_KEY: WireKey = wire_key(Key::for_path::<RelayBody>("odyssey/Relay"));

fn write_relay(
    unit: [u8; 6],
    channel: Channel,
    bytes: &List<u8, MAX_RELAYED_TRANSFER>,
    buffer: &mut [u8],
) -> Result<usize, postcard::Error> {
    let body = (serde_bytes::Bytes::new(&unit), channel, bytes);
    postcard::to_slice(&body, buffer).map(|bytes| bytes.len())
}

fn write_header(
    key: WireKey,
    seq_no: VarSeq,
    buffer: &mut [u8],
) -> Result<(usize, &mut [u8]), postcard::Error> {
    // postcard-rpc builds a `Key4` only by folding an 8-byte key pairwise with XOR, and a pair
    // whose second byte is zero folds to its first byte.
    let [a, b, c, d] = key;
    let folded = postcard::from_bytes::<Key>(&[a, 0, b, 0, c, 0, d, 0])?;
    let header = VarHeader {
        key: VarKey::Key4(Key4::from_key8(folded)),
        seq_no,
    };
    let (header, buffer) = header
        .write_to_slice(buffer)
        .ok_or(postcard::Error::SerializeBufferFull)?;
    Ok((header.len(), buffer))
}

fn write_keyed(
    key: WireKey,
    seq_no: VarSeq,
    buffer: &mut [u8],
    body: impl FnOnce(&mut [u8]) -> Result<usize, postcard::Error>,
) -> Result<usize, postcard::Error> {
    let (header, buffer) = write_header(key, seq_no, buffer)?;
    Ok(header + body(buffer)?)
}

fn write_topic<T: Topic>(body: &T::Message, buffer: &mut [u8]) -> Result<usize, postcard::Error>
where
    T::Message: serde::Serialize,
{
    write_keyed(wire_key(T::TOPIC_KEY), TOPIC_SEQ, buffer, |buffer| {
        write_body!(buffer, body)
    })
}

fn decode_header(message: &[u8]) -> Option<(WireKey, u16, &[u8])> {
    let (header, body) = VarHeader::take_from_slice(message)?;
    let VarKey::Key4(key) = header.key else {
        return None;
    };
    let id = match header.seq_no {
        VarSeq::Seq1(id) => u16::from(id),
        VarSeq::Seq2(id) => id,
        VarSeq::Seq4(id) => u16::try_from(id).ok()?,
    };
    Some((key.to_bytes(), id, body))
}

fn decode_request<R, M>(
    (key, id, body): (WireKey, u16, &[u8]),
    decode: impl FnOnce(WireKey, &[u8]) -> Result<R, postcard::Error>,
    request: impl FnOnce(u16, R) -> M,
) -> Item<M> {
    if id == 0 {
        return Item::Malformed(Malformed::Message);
    }
    match decode(key, body) {
        Ok(body) => Item::Message(request(id, body)),
        Err(_) => Item::Undecodable(id),
    }
}

fn encode_reply<R>(
    id: u16,
    key: WireKey,
    result: &Result<R, Error>,
    buffer: &mut [u8],
    write: impl FnOnce(&R, &mut [u8]) -> Result<usize, postcard::Error>,
) -> Result<usize, postcard::Error> {
    match result {
        Ok(response) => write_keyed(key, VarSeq::Seq2(id), buffer, |buffer| {
            write(response, buffer)
        }),
        Err(error) => write_keyed(ERROR_KEY, VarSeq::Seq2(id), buffer, |buffer| {
            write_body!(buffer, error)
        }),
    }
}

fn single_header(transfer: &[u8]) -> Option<(WireKey, u16, &[u8])> {
    let message = Reader::<HostMsg>::new(Channel::Control, transfer).single_message()?;
    decode_header(message)
}

/// Returns the request of endpoint `E` in `transfer`, or `None` if the transfer does not hold
/// exactly one such request under request ID `id`.
///
/// A server that handles only one endpoint does not link any other decoder.
///
/// Since: Unreleased.
#[must_use]
pub fn single_request<E: Endpoint>(transfer: &[u8], id: u16) -> Option<E::Request>
where
    E::Request: DeserializeOwned,
{
    let (key, found, body) = single_header(transfer)?;
    (found == id && key == wire_key(E::REQ_KEY))
        .then(|| exact(body).ok())
        .flatten()
}

/// Returns the reply to endpoint `E` in `transfer`, or `None` if the transfer does not hold
/// exactly one such reply or refusal under request ID `id`.
///
/// A refusal comes back as `Err`.
///
/// Since: Unreleased.
#[must_use]
pub fn single_reply<E: Endpoint>(transfer: &[u8], id: u16) -> Option<Result<E::Response, Error>>
where
    E::Response: DeserializeOwned,
{
    let (key, found, body) = single_header(transfer)?;
    if found != id {
        return None;
    }
    if key == ERROR_KEY {
        return exact(body).ok().map(Err);
    }
    (key == wire_key(E::RESP_KEY))
        .then(|| exact(body).ok())
        .flatten()
        .map(Ok)
}

/// Returns the host's `Hello` written to the marker board's Hello characteristic, or `None` if
/// `transfer` is not one `Hello` request with request ID 1.
///
/// The characteristic decodes no other tracker endpoint.
#[must_use]
pub fn marker_host_hello(transfer: &[u8]) -> Option<HostHello> {
    single_request::<tracker_endpoints::HelloEp>(transfer, 1)
}

/// Reads the key and the sequence number of every control message in `transfer` without
/// decoding a payload. A message without a readable header yields `None`.
///
/// A relay uses this to filter by endpoint, so it does not link a decoder for the traffic it
/// forwards.
///
/// Since: Unreleased.
pub fn control_headers(transfer: &[u8]) -> impl Iterator<Item = Option<(WireKey, u16)>> + '_ {
    let mut reader = Reader::<HostMsg>::new(Channel::Control, transfer);
    core::iter::from_fn(move || {
        let message = reader.take_message()?;
        Some(
            message
                .ok()
                .and_then(decode_header)
                .map(|(key, id, _)| (key, id)),
        )
    })
}

/// Reads the requests in `transfer` for a tracker. A request that this build can't read is `Err`
/// with its id, for the tracker to answer with [`Error::Unsupported`]. Anything without a usable
/// id is dropped.
///
/// Since: Unreleased.
pub fn tracker_requests(transfer: &[u8]) -> impl Iterator<Item = Result<HostMsg, u16>> + '_ {
    Reader::<HostMsg>::new(Channel::Control, transfer).filter_map(|item| {
        #[cfg(feature = "defmt")]
        if let Item::Malformed(why) = &item {
            defmt::warn!(
                "Dropping malformed host message: {}",
                defmt::Debug2Format(why)
            );
        }
        match item {
            Item::Message(message) => Some(Ok(message)),
            Item::Undecodable(id) => Some(Err(id)),
            Item::Unknown(_) | Item::Malformed(_) => None,
        }
    })
}

/// Whether a dongle relays `transfer` to a tracker for a host of another protocol version: it
/// holds at least one request, and only `Hello` and `Ota` requests.
///
/// Since: Unreleased.
#[must_use]
pub fn is_update_transfer(transfer: &[u8]) -> bool {
    let mut headers = control_headers(transfer).peekable();
    headers.peek().is_some()
        && headers.all(|header| matches!(header, Some((HELLO_KEY | OTA_KEY, id)) if id != 0))
}

/// Decodes a reply or an event from the control channel. A key that is neither a known topic
/// nor a reply to a pending request ID is treated as an event that a newer peer defines.
#[cfg(any(feature = "std", not(feature = "device")))]
fn decode_control<R, M>(
    message: &[u8],
    topic: impl FnOnce(WireKey, &[u8]) -> Option<Result<M, postcard::Error>>,
    decode: impl FnOnce(WireKey, &[u8]) -> Result<R, postcard::Error>,
    reply: impl FnOnce(u16, WireKey, Result<R, Error>) -> M,
) -> Item<M> {
    let Some((key, id, body)) = decode_header(message) else {
        return Item::Malformed(Malformed::Message);
    };
    if let Some(event) = topic(key, body) {
        return event.map_or(Item::Malformed(Malformed::Message), Item::Message);
    }
    if id == 0 {
        return Item::Unknown(0);
    }
    let result = if key == ERROR_KEY {
        exact(body).map(Err)
    } else {
        decode(key, body).map(Ok)
    };
    match result {
        Ok(result) => Item::Message(reply(id, key, result)),
        Err(_) => Item::Undecodable(id),
    }
}

impl Message for HostMsg {
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        let Self::Request { id, body } = self;
        body.write_request(*id, buffer)
    }
}

impl Decode for HostMsg {
    fn decode(_channel: Channel, message: &[u8]) -> Item<Self> {
        let Some(header) = decode_header(message) else {
            return Item::Malformed(Malformed::Message);
        };
        decode_request(header, Request::read_request, |id, body| Self::Request {
            id,
            body,
        })
    }
}

impl Message for UnitMsg {
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        use unit_topics::{
            ImageChunkTopic, ImageObjectTopic, ImageStatusTopic, PairingResultTopic, VendorTopic,
        };
        match self {
            Self::Response { id, key, result } => {
                encode_reply(*id, *key, result, buffer, Response::write_body)
            }
            Self::PairingResult(body) => write_topic::<PairingResultTopic>(body, buffer),
            Self::ImageStatus(body) => write_topic::<ImageStatusTopic>(body, buffer),
            Self::ImageChunk(body) => write_topic::<ImageChunkTopic>(body, buffer),
            Self::ImageObject(body) => write_topic::<ImageObjectTopic>(body, buffer),
            Self::Vendor(body) => write_topic::<VendorTopic>(body, buffer),
            Self::MarkersReport(_)
            | Self::SparseMarkersReport(_)
            | Self::ImuReport(_)
            | Self::ImuBatch(_)
            | Self::ImpactReport(_)
            | Self::BatteryReport(_)
            | Self::LegacyCombinedMarkersReport(_)
            | Self::SpotsReport(_) => write_body!(buffer, self),
        }
    }
}

#[cfg(any(feature = "std", not(feature = "device")))]
impl Decode for UnitMsg {
    fn decode(channel: Channel, message: &[u8]) -> Item<Self> {
        match channel {
            Channel::Data => super::frame::decode_compact(message, UNIT_REPORTS),
            Channel::Control => decode_control(
                message,
                Self::read_topic,
                Request::read_response,
                |id, key, result| Self::Response { id, key, result },
            ),
        }
    }
}

impl Message for HostToDongle {
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Request { id, body } => body.write_request(*id, buffer),
            Self::Relay {
                unit,
                channel,
                bytes,
            } => write_keyed(RELAY_KEY, TOPIC_SEQ, buffer, |buffer| {
                write_relay(*unit, *channel, bytes, buffer)
            }),
        }
    }
}

impl Decode for HostToDongle {
    fn decode(_channel: Channel, message: &[u8]) -> Item<Self> {
        let Some(header) = decode_header(message) else {
            return Item::Malformed(Malformed::Message);
        };
        if header.0 == RELAY_KEY {
            return exact::<RelayBody>(header.2).map_or(
                Item::Malformed(Malformed::Message),
                |relay| {
                    Item::Message(Self::Relay {
                        unit: relay.unit,
                        channel: relay.channel,
                        bytes: relay.bytes,
                    })
                },
            );
        }
        decode_request(header, DongleRequest::read_request, |id, body| {
            Self::Request { id, body }
        })
    }
}

impl Message for DongleToHost {
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        use dongle_topics::{
            AccessoryCompletionTopic, AccessoryEventTopic, DevicesChangedTopic, PairingResultTopic,
        };
        match self {
            Self::Response { id, key, result } => {
                encode_reply(*id, *key, result, buffer, DongleResponse::write_body)
            }
            Self::DevicesChanged(body) => write_topic::<DevicesChangedTopic>(body, buffer),
            Self::PairingResult(body) => write_topic::<PairingResultTopic>(body, buffer),
            Self::AccessoryCompletion(body) => {
                write_topic::<AccessoryCompletionTopic>(body, buffer)
            }
            Self::AccessoryEvent(body) => write_topic::<AccessoryEventTopic>(body, buffer),
            Self::Relay {
                unit,
                channel: Channel::Data,
                bytes,
            } => write_relay(*unit, Channel::Data, bytes, buffer),
            Self::Relay {
                unit,
                channel: Channel::Control,
                bytes,
            } => write_keyed(RELAY_KEY, TOPIC_SEQ, buffer, |buffer| {
                write_relay(*unit, Channel::Control, bytes, buffer)
            }),
        }
    }
}

#[cfg(any(feature = "std", not(feature = "device")))]
impl Decode for DongleToHost {
    fn decode(channel: Channel, message: &[u8]) -> Item<Self> {
        let relay = |body: &[u8]| {
            exact::<RelayBody>(body)
                .ok()
                .filter(|relay| relay.channel == channel)
                .map(|relay| Self::Relay {
                    unit: relay.unit,
                    channel: relay.channel,
                    bytes: relay.bytes,
                })
        };
        match channel {
            Channel::Data => {
                relay(message).map_or(Item::Malformed(Malformed::Message), Item::Message)
            }
            Channel::Control => decode_control(
                message,
                |key, body| {
                    if key == RELAY_KEY {
                        return Some(relay(body).ok_or(postcard::Error::DeserializeBadEncoding));
                    }
                    Self::read_topic(key, body)
                },
                DongleRequest::read_response,
                |id, key, result| Self::Response { id, key, result },
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DONGLE_ENDPOINT_KEYS, DongleRequest, Request, TRACKER_ENDPOINT_KEYS};

    #[test]
    fn endpoint_registries_match_discovery_request_keys() {
        assert!(TRACKER_ENDPOINT_KEYS.contains(&Request::SupportedEndpoints.key()));
        assert!(DONGLE_ENDPOINT_KEYS.contains(&DongleRequest::SupportedEndpoints.key()));
        for keys in [TRACKER_ENDPOINT_KEYS, DONGLE_ENDPOINT_KEYS] {
            for (index, key) in keys.iter().enumerate() {
                assert!(
                    !keys[..index].contains(key),
                    "ambiguous wire key {key:02x?}"
                );
            }
        }
    }
}
