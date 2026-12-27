//! Transfers hold length-prefixed messages for USB, BLE, and relays. Control messages start
//! with a postcard-rpc header. Data messages are compact reports with one-byte tags.
//!
//! The channel a transfer arrives on selects the decoder, so no byte of a message says which
//! kind it is. Each message is decoded within its declared length. A payload that is truncated
//! or has trailing bytes is rejected, rather than having its missing fields filled in.

use core::marker::PhantomData;

use serde::de::DeserializeOwned;

use super::{Channel, MAX_MESSAGE, ReportKind, ReportSupport, UnitMsg};

/// A message a [`Writer`] encodes.
///
/// Since: Unreleased.
pub trait Message {
    /// Encodes a control message or a compact report into `buffer`, without its transfer length
    /// prefix, and returns the number of bytes written.
    ///
    /// # Errors
    ///
    /// Returns a postcard serialization error, including when `buffer` is too small.
    fn encode(&self, buffer: &mut [u8]) -> Result<usize, postcard::Error>;
}

/// A message a [`Reader`] decodes.
///
/// Since: Unreleased.
pub trait Decode: Sized {
    /// Decodes one message received on `channel`, rejecting payloads outside its schema.
    fn decode(channel: Channel, message: &[u8]) -> Item<Self>;
}

/// Reason a message could not be read.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// The length prefix is broken, zero, or longer than the rest of the transfer. The reader
    /// cannot find the next message and stops.
    Length,
    /// The message is longer than [`MAX_MESSAGE`]. It is skipped.
    TooLong,
    /// The variant is known, but its payload does not decode. The message is skipped.
    Message,
}

/// One message of a transfer.
///
/// Since: Unreleased.
#[derive(Clone, Debug, PartialEq)]
pub enum Item<M> {
    /// A decoded message.
    Message(M),
    /// A report variant or topic that a newer peer defines.
    Unknown(u16),
    /// A control message with a readable request ID but an unknown key or invalid payload. A
    /// device answers an undecodable request with
    /// [`Error::Unsupported`](super::Error::Unsupported).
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
    channel: Channel,
    message: PhantomData<fn() -> M>,
    report_support: Option<ReportSupport>,
}

impl<'a, M> Reader<'a, M> {
    /// Creates a reader for `transfer`, which arrived on `channel`.
    #[must_use]
    pub const fn new(channel: Channel, transfer: &'a [u8]) -> Self {
        Self {
            rest: transfer,
            channel,
            message: PhantomData,
            report_support: None,
        }
    }

    /// Creates a reader that skips unsupported compact-report tags before decoding payloads.
    #[must_use]
    pub const fn with_report_support(mut self, report_support: ReportSupport) -> Self {
        self.report_support = Some(report_support);
        self
    }

    pub(crate) fn single_message(mut self) -> Option<&'a [u8]> {
        let message = self.take_message()?.ok()?;
        self.rest.is_empty().then_some(message)
    }

    pub(crate) fn take_message(&mut self) -> Option<Result<&'a [u8], Malformed>> {
        if self.rest.is_empty() {
            return None;
        }
        let parsed = postcard::take_from_bytes::<u16>(self.rest)
            .ok()
            .filter(|(length, rest)| *length != 0 && usize::from(*length) <= rest.len());
        let Some((length, rest)) = parsed else {
            self.rest = &[];
            return Some(Err(Malformed::Length));
        };
        let (message, rest) = rest.split_at(usize::from(length));
        self.rest = rest;
        Some(if message.len() > MAX_MESSAGE {
            Err(Malformed::TooLong)
        } else {
            Ok(message)
        })
    }
}

impl<M: Decode> Iterator for Reader<'_, M> {
    type Item = Item<M>;

    fn next(&mut self) -> Option<Item<M>> {
        let channel = self.channel;
        let report_support = self.report_support;
        self.take_message().map(|message| {
            message.map_or_else(Item::Malformed, |message| {
                if channel == Channel::Data
                    && let Some(support) = report_support
                    && let Some(&tag) = message.first()
                    && ReportKind::from_tag(tag).is_some_and(|kind| !support.contains(kind))
                {
                    return Item::Unknown(u16::from(tag));
                }
                M::decode(channel, message)
            })
        })
    }
}

/// Decodes a compact report whose enum defines `variants` report tags. A tag equal to or greater
/// than `variants` decodes as an [`Item::Unknown`].
#[cfg(any(feature = "std", not(feature = "device")))]
pub(crate) fn decode_compact<M: DeserializeOwned>(message: &[u8], variants: u16) -> Item<M> {
    let Ok((tag, _)) = postcard::take_from_bytes::<u32>(message) else {
        return Item::Malformed(Malformed::Message);
    };
    // A tag below 0x80 fits in one byte. A longer encoding of it is not canonical.
    if tag < 0x80 && message.first().is_some_and(|byte| byte & 0x80 != 0) {
        return Item::Malformed(Malformed::Message);
    }
    if tag >= u32::from(variants) {
        return Item::Unknown(u16::try_from(tag).unwrap_or(u16::MAX));
    }
    exact(message).map_or(Item::Malformed(Malformed::Message), Item::Message)
}

/// Decodes `bytes` as exactly one `T` that uses every byte. `postcard::from_bytes` on its own
/// ignores leftover bytes.
pub(crate) fn exact<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, postcard::Error> {
    match postcard::take_from_bytes(bytes)? {
        (value, []) => Ok(value),
        _ => Err(postcard::Error::DeserializeBadEncoding),
    }
}

/// Reason a message was not written.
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
            Self::TooLong => "message is longer than MAX_MESSAGE",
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
    /// Creates a writer that fills at most `limit` bytes of `buf`.
    #[must_use]
    pub fn new(buf: &'a mut [u8], limit: usize) -> Self {
        let limit = limit.min(buf.len());
        Self {
            buf: &mut buf[..limit],
            used: 0,
        }
    }

    /// Returns the number of bytes written so far.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.used
    }

    /// Returns `true` if no message has been written.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// Shortens the transfer, keeping the first `len` bytes and dropping the rest.
    ///
    /// `len` must be a message boundary that [`Writer::len`] returned earlier.
    pub fn truncate(&mut self, len: usize) {
        self.used = self.used.min(len);
    }

    /// Appends a message to the transfer.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::DoesNotFit`] if the message does not fit within the limit, or
    /// [`WriteError::TooLong`] if it is longer than [`MAX_MESSAGE`]. The transfer is unchanged
    /// in both cases.
    pub fn push<M: Message>(&mut self, message: &M) -> Result<(), WriteError> {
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
        // Most messages are shorter than 128 bytes and have a one-byte prefix. A longer message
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

    /// Consumes the writer and returns the transfer written so far.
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
    /// Returns `self` followed by `next` as one message, or `None` if they do not merge.
    fn join(&self, next: &Self) -> Option<Self>;
}

impl Batch for UnitMsg {
    fn join(&self, next: &Self) -> Option<Self> {
        self.join_imu(next)
    }
}

/// Fills one transfer with `first` and the queued messages after it, in order. Adjacent reports
/// that [`Batch::join`] accepts become one message.
///
/// It takes only what is already queued. Returns the bytes used and the first message that does
/// not fit, which starts the next transfer.
///
/// # Errors
///
/// Returns the error of [`Writer::push`] when `first` does not fit. No queued message has
/// been taken in that case.
///
/// Since: Unreleased.
pub fn pack_queued<M: Message + Batch>(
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
            if writer.push(&joined).is_err() {
                writer.push(&last)?;
                return Ok((writer.len(), Some(next)));
            }
            last = joined;
        } else {
            let start = writer.len();
            if writer.push(&next).is_err() {
                return Ok((start, Some(next)));
            }
            last = next;
            last_start = start;
        }
    }
    Ok((writer.len(), None))
}
