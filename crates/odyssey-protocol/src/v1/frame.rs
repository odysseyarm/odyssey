//! Transfers retain length-prefixed messages for USB, BLE and relays. Control requests and replies
//! carry postcard-rpc headers; compact reports keep their one-byte tags.
//!
//! Each message is decoded within its declared length. Truncated or trailing payload bytes are
//! rejected instead of supplying missing fields.

use core::marker::PhantomData;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{MAX_MESSAGE, UnitMsg};

/// A message enum a [`Reader`] decodes.
///
/// Since: Unreleased.
pub trait Message {
    /// Number of variants this definition knows. A decode failure on a tag at or above it is
    /// an [`Item::Unknown`].
    const VARIANTS: u16;

    /// Encodes a control envelope or a compact report without its transfer length prefix.
    ///
    /// # Errors
    ///
    /// Returns postcard serialization errors, including insufficient buffer capacity.
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error>
    where
        Self: Serialize + Sized,
    {
        postcard::to_slice(self, buffer).map(|bytes| bytes.len())
    }

    /// Rejects payloads outside the message's schema.
    fn decode(message: &[u8]) -> Item<Self>
    where
        Self: DeserializeOwned,
    {
        decode_message(message)
    }
}

/// Why a message could not be read.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// The length prefix is broken, zero, or longer than the rest of the transfer. The reader
    /// cannot find the next message and stops.
    Length,
    /// The message is longer than [`MAX_MESSAGE`]. It is skipped.
    TooLong,
    /// A known variant whose payload does not decode. The message is skipped.
    Message,
}

/// One message of a transfer.
///
/// Since: Unreleased.
#[derive(Clone, Debug, PartialEq)]
pub enum Item<M> {
    /// A decoded message.
    Message(M),
    /// A variant a newer peer defines.
    Unknown(u16),
    /// A request whose body does not decode, usually a variant a newer host defines. The
    /// receiver answers [`Error::Unsupported`](super::Error::Unsupported) under this id.
    Undecodable(u16),
    /// A message that is not readable.
    Malformed(Malformed),
}

/// Reads the messages of one transfer in order.
///
/// A transfer that does not start with a valid length yields one [`Malformed::Length`].
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct Reader<'a, M> {
    rest: &'a [u8],
    message: PhantomData<fn() -> M>,
}

impl<'a, M> Reader<'a, M> {
    /// Reads `transfer`.
    #[must_use]
    pub const fn new(transfer: &'a [u8]) -> Self {
        Self {
            rest: transfer,
            message: PhantomData,
        }
    }
}

impl<M: Message + DeserializeOwned> Iterator for Reader<'_, M> {
    type Item = Item<M>;

    fn next(&mut self) -> Option<Item<M>> {
        if self.rest.is_empty() {
            return None;
        }
        let parsed = postcard::take_from_bytes::<u16>(self.rest)
            .ok()
            .filter(|(length, rest)| *length != 0 && usize::from(*length) <= rest.len());
        let Some((length, rest)) = parsed else {
            self.rest = &[];
            return Some(Item::Malformed(Malformed::Length));
        };
        let (message, rest) = rest.split_at(usize::from(length));
        self.rest = rest;
        if message.len() > MAX_MESSAGE {
            return Some(Item::Malformed(Malformed::TooLong));
        }
        Some(M::decode(message))
    }
}

pub(crate) fn decode_message<M: Message + DeserializeOwned>(message: &[u8]) -> Item<M> {
    // Noncanonical RPC tags must not enter the schema-free compact decoder.
    if message.first().is_some_and(|byte| byte & 0x80 != 0)
        && postcard::take_from_bytes::<u32>(message).is_ok_and(|(tag, _)| tag < 0x80)
    {
        return Item::Malformed(Malformed::Message);
    }
    if let Ok(message) = exact(message) {
        return Item::Message(message);
    }
    if let Ok((tag, _)) = postcard::take_from_bytes::<u32>(message)
        && tag >= u32::from(M::VARIANTS)
    {
        return Item::Unknown(u16::try_from(tag).unwrap_or(u16::MAX));
    }
    Item::Malformed(Malformed::Message)
}

/// Decodes `bytes` as one `T` that fills them; `postcard::from_bytes` ignores leftover bytes.
pub(crate) fn exact<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, postcard::Error> {
    match postcard::take_from_bytes(bytes)? {
        (value, []) => Ok(value),
        _ => Err(postcard::Error::DeserializeBadEncoding),
    }
}

/// Why a message was not written.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The message does not fit in what is left of the buffer. Nothing was written.
    DoesNotFit,
    /// The message is longer than [`MAX_MESSAGE`]. Nothing was written.
    TooLong,
}

impl core::fmt::Display for WriteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::DoesNotFit => "message does not fit the transfer",
            Self::TooLong => "message exceeds MAX_MESSAGE",
        })
    }
}

impl core::error::Error for WriteError {}

/// Packs messages into one transfer.
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct Writer<'a> {
    buf: &'a mut [u8],
    used: usize,
}

impl<'a> Writer<'a> {
    /// A writer that fills at most `limit` bytes of `buf`.
    #[must_use]
    pub fn new(buf: &'a mut [u8], limit: usize) -> Self {
        let limit = limit.min(buf.len());
        Self {
            buf: &mut buf[..limit],
            used: 0,
        }
    }

    /// Bytes written so far.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.used
    }

    /// Whether no message was written.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// Cuts the transfer back to its first `len` bytes, which must end at a message boundary
    /// returned earlier by [`Writer::len`].
    pub fn truncate(&mut self, len: usize) {
        self.used = self.used.min(len);
    }

    /// Appends one message.
    ///
    /// # Errors
    ///
    /// [`WriteError::DoesNotFit`] when it does not fit the limit, [`WriteError::TooLong`] when
    /// it exceeds [`MAX_MESSAGE`]. The transfer is unchanged in both cases.
    pub fn push<M: Message + Serialize>(&mut self, message: &M) -> Result<(), WriteError> {
        let start = self.used;
        let body = start + 1;
        if body > self.buf.len() {
            return Err(WriteError::DoesNotFit);
        }
        let length = message
            .encode(&mut self.buf[body..])
            .map_err(|_end_of_buffer| WriteError::DoesNotFit)?;
        if length > MAX_MESSAGE {
            return Err(WriteError::TooLong);
        }
        // Most messages are shorter than 128 bytes and their prefix is one byte; a longer one
        // is shifted up to make room for the second prefix byte.
        let mut prefix_length = 1;
        if length >= 0x80 {
            if body + 1 + length > self.buf.len() {
                return Err(WriteError::DoesNotFit);
            }
            self.buf.copy_within(body..body + length, body + 1);
            prefix_length = 2;
        }
        let length = u16::try_from(length).map_err(|_overflow| WriteError::TooLong)?;
        postcard::to_slice(&length, &mut self.buf[start..start + prefix_length])
            .map_err(|_end_of_buffer| WriteError::DoesNotFit)?;
        self.used = start + prefix_length + usize::from(length);
        Ok(())
    }

    /// The transfer written so far.
    #[must_use]
    pub fn finish(self) -> &'a [u8] {
        let buf: &'a [u8] = self.buf;
        &buf[..self.used]
    }
}

/// A message that adjacent queued messages can merge into.
///
/// Since: Unreleased.
pub trait Batch: Sized {
    /// `self` followed by `next` as one message, or `None` when they do not merge.
    fn join(&self, next: &Self) -> Option<Self>;
}

impl Batch for UnitMsg {
    fn join(&self, next: &Self) -> Option<Self> {
        self.join_accel(next)
    }
}

/// Encodes `first` into `buf`, then the messages `queued` yields for as long as the transfer
/// stays within `limit` bytes.
///
/// Messages that [`Batch::join`] merges, such as consecutive IMU reports, share one message. No
/// message moves past another, so a receiver that reads the transfer front to back sees the
/// queue order.
///
/// Returns the bytes used and the message that did not fit. That message starts the next
/// transfer.
///
/// # Errors
///
/// Returns the error of [`Writer::push`] when `first` does not fit. No queued message has
/// been taken in that case.
///
/// Since: Unreleased.
pub fn pack_queued<M: Message + Serialize + Batch>(
    first: M,
    mut queued: impl FnMut() -> Option<M>,
    buf: &mut [u8],
    limit: usize,
) -> Result<(usize, Option<M>), WriteError> {
    let mut writer = Writer::new(buf, limit);
    writer.push(&first)?;
    let mut last = first;
    let mut last_start = 0;
    while writer.len() < limit {
        let Some(next) = queued() else { break };
        if let Some(joined) = last.join(&next) {
            writer.truncate(last_start);
            if writer.push(&joined).is_ok() {
                last = joined;
                continue;
            }
            // The joined message overflowed; put `last` back and hold `next` for the next transfer.
            writer.push(&last)?;
            return Ok((writer.len(), Some(next)));
        }
        let start = writer.len();
        if writer.push(&next).is_err() {
            return Ok((writer.len(), Some(next)));
        }
        last_start = start;
        last = next;
    }
    Ok((writer.len(), None))
}
