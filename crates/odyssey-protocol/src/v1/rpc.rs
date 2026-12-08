//! Control endpoints use postcard-rpc headers and schema-derived keys. Compact reports and relay
//! envelopes retain their one-byte message tags.

use postcard_rpc::header::{VarHeader, VarKey, VarSeq};
use postcard_rpc::{Endpoint as _, Key};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::frame::{Item, Malformed, Message};
use super::{
    DongleRequest, DongleResponse, DongleToHost, Error, Hello, HostHello, HostMsg, HostToDongle,
    Request, Response, UnitMsg,
};

postcard_rpc::endpoint!(TrackerControl, Request, Result<Response, Error>, "odyssey/tracker/control");
postcard_rpc::endpoint!(TrackerHello, HostHello, Result<Hello, Error>, "odyssey/tracker/hello");
postcard_rpc::endpoint!(DongleControl, DongleRequest, Result<DongleResponse, Error>, "odyssey/dongle/control");
postcard_rpc::endpoint!(DongleHello, HostHello, Result<Hello, Error>, "odyssey/dongle/hello");

fn encode_rpc(
    tag: u8,
    key: Key,
    id: u16,
    value: &impl Serialize,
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
    let length = postcard::to_slice(value, buffer)?.len();
    Ok(1 + header.len() + length)
}

fn rpc_header(message: &[u8]) -> Option<(Key, u16, &[u8])> {
    let (_, bytes) = message.split_first()?;
    let (header, bytes) = VarHeader::take_from_slice(bytes)?;
    let VarKey::Key8(key) = header.key else {
        return None;
    };
    let id = match header.seq_no {
        VarSeq::Seq1(id) => u16::from(id),
        VarSeq::Seq2(id) => id,
        VarSeq::Seq4(id) => u16::try_from(id).ok()?,
    };
    (id != 0).then_some((key, id, bytes))
}

fn decode_request<R: DeserializeOwned>(
    message: &[u8],
    control_key: Key,
    hello_key: Key,
    hello: impl FnOnce(HostHello) -> R,
) -> Option<(u16, Result<R, postcard::Error>)> {
    let (key, id, bytes) = rpc_header(message)?;
    let body = if key == hello_key {
        postcard::from_bytes(bytes).map(hello)
    } else if key == control_key {
        postcard::from_bytes(bytes)
    } else {
        Err(postcard::Error::DeserializeBadEncoding)
    };
    Some((id, body))
}

#[cfg(any(feature = "std", not(feature = "device")))]
fn decode_response<R: DeserializeOwned>(
    message: &[u8],
    control_key: Key,
    hello_key: Key,
    hello: impl FnOnce(Hello) -> R,
) -> Option<(u16, Result<R, Error>)> {
    let (key, id, bytes) = rpc_header(message)?;
    let body = if key == hello_key {
        postcard::from_bytes::<Result<Hello, Error>>(bytes)
            .ok()?
            .map(hello)
    } else if key == control_key {
        postcard::from_bytes(bytes).ok()?
    } else {
        return None;
    };
    Some((id, body))
}

impl Message for HostMsg {
    const VARIANTS: u16 = 1;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        let Self::Request { id, body } = self;
        match body {
            Request::Hello(hello) => encode_rpc(0, TrackerHello::REQ_KEY, *id, hello, buffer),
            body => encode_rpc(0, TrackerControl::REQ_KEY, *id, body, buffer),
        }
    }

    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        match decode_request(
            message,
            TrackerControl::REQ_KEY,
            TrackerHello::REQ_KEY,
            Request::Hello,
        ) {
            Some((id, Ok(body))) => Item::Message(Self::Request { id, body }),
            Some((id, Err(_))) => Item::Undecodable(id),
            None => Item::Malformed(Malformed::Message),
        }
    }
}

impl Message for UnitMsg {
    const VARIANTS: u16 = 13;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Response {
                id,
                result: Ok(Response::Hello(hello)),
            } => encode_rpc(
                7,
                TrackerHello::RESP_KEY,
                *id,
                &Ok::<_, Error>(hello),
                buffer,
            ),
            Self::Response { id, result } => {
                encode_rpc(7, TrackerControl::RESP_KEY, *id, result, buffer)
            }
            message => postcard::to_slice(message, buffer).map(|bytes| bytes.len()),
        }
    }

    #[cfg(any(feature = "std", not(feature = "device")))]
    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&7) {
            return super::frame::decode_message(message);
        }
        match decode_response(
            message,
            TrackerControl::RESP_KEY,
            TrackerHello::RESP_KEY,
            Response::Hello,
        ) {
            Some((id, result)) => Item::Message(Self::Response { id, result }),
            None => Item::Malformed(Malformed::Message),
        }
    }
}

impl Message for HostToDongle {
    const VARIANTS: u16 = 2;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Request {
                id,
                body: DongleRequest::Hello(hello),
            } => encode_rpc(0, DongleHello::REQ_KEY, *id, hello, buffer),
            Self::Request { id, body } => encode_rpc(0, DongleControl::REQ_KEY, *id, body, buffer),
            message @ Self::Relay { .. } => {
                postcard::to_slice(message, buffer).map(|bytes| bytes.len())
            }
        }
    }

    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        match decode_request(
            message,
            DongleControl::REQ_KEY,
            DongleHello::REQ_KEY,
            DongleRequest::Hello,
        ) {
            Some((id, Ok(body))) => Item::Message(Self::Request { id, body }),
            Some((id, Err(_))) => Item::Undecodable(id),
            None => Item::Malformed(Malformed::Message),
        }
    }
}

impl Message for DongleToHost {
    const VARIANTS: u16 = 6;

    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error> {
        match self {
            Self::Response {
                id,
                result: Ok(DongleResponse::Hello(hello)),
            } => encode_rpc(
                0,
                DongleHello::RESP_KEY,
                *id,
                &Ok::<_, Error>(hello),
                buffer,
            ),
            Self::Response { id, result } => {
                encode_rpc(0, DongleControl::RESP_KEY, *id, result, buffer)
            }
            message => postcard::to_slice(message, buffer).map(|bytes| bytes.len()),
        }
    }

    #[cfg(any(feature = "std", not(feature = "device")))]
    fn decode(message: &[u8]) -> Item<Self> {
        if message.first() != Some(&0) {
            return super::frame::decode_message(message);
        }
        match decode_response(
            message,
            DongleControl::RESP_KEY,
            DongleHello::RESP_KEY,
            DongleResponse::Hello,
        ) {
            Some((id, result)) => Item::Message(Self::Response { id, result }),
            None => Item::Malformed(Malformed::Message),
        }
    }
}
