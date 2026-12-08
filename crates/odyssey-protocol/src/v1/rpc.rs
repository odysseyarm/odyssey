//! Control messages use postcard-rpc headers with one key per request and reply variant.
//!
//! A key derives from the variant name and payload schema, so a peer refuses exactly the commands
//! whose schema it does not share. Compact reports and relay envelopes retain their one-byte tags.

use postcard_rpc::Key;
use postcard_rpc::header::{VarHeader, VarKey, VarSeq};
use postcard_schema::Schema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::frame::{Item, Malformed, Message, exact};
use super::{
    DongleRequest, DongleResponse, DongleToHost, Error, HostMsg, HostToDongle, Request, Response,
    UnitMsg,
};

/// Key of a refused request. [`Error`] encodes as a `u16` code, so added codes keep this key.
///
/// Since: Unreleased.
pub const ERROR_KEY: Key = Key::for_path::<Error>("odyssey/Error");

/// A set of requests or replies whose variants each have their own postcard-rpc key.
///
/// The key hashes `odyssey/<enum>/<variant>` with the payload schema. Appending a variant leaves
/// the other keys unchanged; renaming a variant or changing its payload changes its key.
///
/// The body after the header is the postcard encoding of the whole enum, variant tag included.
/// A receiver decodes it with the one enum decoder and then requires the key of the decoded
/// variant, which costs firmware one key table instead of one decoder per key. Variants are
/// therefore append-only: an inserted, reordered or removed variant shifts the tags after it.
///
/// Since: Unreleased.
pub trait Keyed {
    /// Key of this variant.
    fn key(&self) -> Key;
}

// The variant constructor names the payload type, so the tables below list variants only.
const fn payload_key<T: Schema, R>(_variant: fn(T) -> R, path: &str) -> Key {
    Key::for_path::<T>(path)
}

/// Implements [`Keyed`] for an enum from its unit variants and its one-payload variants.
macro_rules! keyed {
    ($name:ident { $($unit:ident),+ } { $($data:ident),+ }) => {
        impl Keyed for $name {
            fn key(&self) -> Key {
                match self {
                    $(Self::$unit => const {
                        Key::for_path::<()>(concat!(
                            "odyssey/",
                            stringify!($name),
                            "/",
                            stringify!($unit)
                        ))
                    },)+
                    $(Self::$data(_) => const {
                        payload_key(
                            $name::$data,
                            concat!("odyssey/", stringify!($name), "/", stringify!($data)),
                        )
                    },)+
                }
            }
        }
    };
}

keyed!(Request {
    FlashSettings, ListBonds, ClearBonds, CancelPairing, GetTransportMode, Reboot, PowerOff
} {
    Hello, ReadProp, ReadConfig, WriteConfig, SetName, AddBond, RemoveBond, StartPairing,
    SetTransportMode, StreamUpdate, ReadRegister, WriteRegister, MarkerHint, Vendor, ImageCommand,
    Ota
});
keyed!(Response { Ok } { Hello, Prop, Config, Bonds, TransportMode, Register, Ota });
keyed!(DongleRequest {
    ListDevices, SubscribeDevices, UnsubscribeDevices, ListBonds, ClearBonds, CancelPairing
} {
    Hello, AddBond, UpdateBondName, StartPairing, Accessory
});
keyed!(DongleResponse { Ok } { Hello, Devices, Bonds });

fn reply_key(result: &Result<impl Keyed, Error>) -> Key {
    result.as_ref().map_or(ERROR_KEY, Keyed::key)
}

fn encode(
    tag: u8,
    key: Key,
    id: u16,
    body: &impl Serialize,
    buffer: &mut [u8],
) -> Result<usize, postcard::Error> {
    let (kind, buffer) = buffer
        .split_first_mut()
        .ok_or(postcard::Error::SerializeBufferFull)?;
    *kind = tag;
    let header = VarHeader {
        key: VarKey::Key8(key),
        seq_no: VarSeq::Seq2(id),
    };
    let (header, buffer) = header
        .write_to_slice(buffer)
        .ok_or(postcard::Error::SerializeBufferFull)?;
    let length = postcard::to_slice(body, buffer)?.len();
    Ok(1 + header.len() + length)
}

fn decode_header(message: &[u8]) -> Option<(Key, u16, &[u8])> {
    let (_, bytes) = message.split_first()?;
    let (header, body) = VarHeader::take_from_slice(bytes)?;
    let VarKey::Key8(key) = header.key else {
        return None;
    };
    let id = match header.seq_no {
        VarSeq::Seq1(id) => u16::from(id),
        VarSeq::Seq2(id) => id,
        VarSeq::Seq4(id) => u16::try_from(id).ok()?,
    };
    (id != 0).then_some((key, id, body))
}

fn decode_request<R: Keyed + DeserializeOwned, M>(
    message: &[u8],
    request: impl FnOnce(u16, R) -> M,
) -> Item<M> {
    let Some((key, id, body)) = decode_header(message) else {
        return Item::Malformed(Malformed::Message);
    };
    match exact::<R>(body) {
        Ok(body) if body.key() == key => Item::Message(request(id, body)),
        _ => Item::Undecodable(id),
    }
}

#[cfg(any(feature = "std", not(feature = "device")))]
fn decode_reply<R: Keyed + DeserializeOwned, M>(
    message: &[u8],
    reply: impl FnOnce(u16, Result<R, Error>) -> M,
) -> Item<M> {
    let decoded = decode_header(message).and_then(|(key, id, body)| {
        let result = exact::<Result<R, Error>>(body).ok()?;
        (reply_key(&result) == key).then(|| reply(id, result))
    });
    decoded.map_or(Item::Malformed(Malformed::Message), Item::Message)
}

impl Message for HostMsg {
    const VARIANTS: u16 = 1;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        let Self::Request { id, body } = self;
        encode(0, body.key(), *id, body, buffer)
    }

    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        decode_request(message, |id, body| Self::Request { id, body })
    }
}

impl Message for UnitMsg {
    const VARIANTS: u16 = 13;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Response { id, result } => encode(7, reply_key(result), *id, result, buffer),
            message => postcard::to_slice(message, buffer).map(|bytes| bytes.len()),
        }
    }

    #[cfg(any(feature = "std", not(feature = "device")))]
    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&7) {
            return super::frame::decode_message(message);
        }
        decode_reply(message, |id, result| Self::Response { id, result })
    }
}

impl Message for HostToDongle {
    const VARIANTS: u16 = 2;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Request { id, body } => encode(0, body.key(), *id, body, buffer),
            message @ Self::Relay { .. } => {
                postcard::to_slice(message, buffer).map(|bytes| bytes.len())
            }
        }
    }

    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        decode_request(message, |id, body| Self::Request { id, body })
    }
}

impl Message for DongleToHost {
    const VARIANTS: u16 = 6;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Response { id, result } => encode(0, reply_key(result), *id, result, buffer),
            message => postcard::to_slice(message, buffer).map(|bytes| bytes.len()),
        }
    }

    #[cfg(any(feature = "std", not(feature = "device")))]
    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        decode_reply(message, |id, result| Self::Response { id, result })
    }
}
